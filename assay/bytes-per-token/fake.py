# NON-PRODUCTION. NEVER MERGE. A provider that counts tokens.
# python3 fake.py <port> <vocab dir> <work dir>. Each op has its own path: /<arm>-<class>-<seed>/...
# The task text carries the plan: CHUNKS:<json list of [file, offset, length]>
import base64, hashlib, json, sys, zipfile
from functools import lru_cache
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import tiktoken, tokenizers
port, vocab, work = int(sys.argv[1]), sys.argv[2], sys.argv[3]
PAT_O = r"""[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]*[\p{Ll}\p{Lm}\p{Lo}\p{M}]+(?i:'s|'t|'re|'ve|'m|'ll|'d)?|[^\r\n\p{L}\p{N}]?[\p{Lu}\p{Lt}\p{Lm}\p{Lo}\p{M}]+[\p{Ll}\p{Lm}\p{Lo}\p{M}]*(?i:'s|'t|'re|'ve|'m|'ll|'d)?|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n/]*|\s*[\r\n]+|\s+(?!\S)|\s+"""
PAT_C = r"""(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+"""
def ranks(name):
    return {base64.b64decode(t): int(r) for t, r in (l.split() for l in open(f"{vocab}/{name}.tiktoken", "rb") if l.strip())}
def tk(name, pat, r): 
    e = tiktoken.Encoding(name, pat_str=pat, mergeable_ranks=r, special_tokens={})
    return lambda t: len(e.encode_ordinary(t))
tek = json.load(open(f"{vocab}/tekken.json"))
n = tek["config"]["default_vocab_size"] - tek["config"]["default_num_special_tokens"]
ds = tokenizers.Tokenizer.from_file(f"{vocab}/deepseek.json")
T = {"o200k": tk("o200k", PAT_O, ranks("o200k_base")), "cl100k": tk("cl100k", PAT_C, ranks("cl100k_base")),
     "tekken": tk("tekken", tek["config"]["pattern"], {base64.b64decode(v["token_bytes"]): i for i, v in enumerate(tek["vocab"][:n])}),
     "deepseek": lambda t: len(ds.encode(t, add_special_tokens=False).ids)}
@lru_cache(20000)
def count(text): return tuple(f(text) for f in T.values())
def text_of(m):
    c = m.get("content")
    return c if isinstance(c, str) else "".join(p.get("text", "") for p in c or [] if isinstance(p, dict))
def tokens(req):
    parts = [json.dumps(req.get("tools", []), ensure_ascii=False)]
    for m in req["messages"]:
        parts.append(text_of(m)); parts += [c["function"]["name"] + c["function"]["arguments"] for c in m.get("tool_calls") or []]
    tot = [4 * len(req["messages"])] * len(T)
    for p in parts: tot = [a + b for a, b in zip(tot, count(p))]
    return dict(zip(T, tot))
from collections import defaultdict
OPS = defaultdict(lambda: {"at": 0, "n": 0, "plan": None})
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def send(self, code, obj):
        b = json.dumps(obj).encode()
        self.send_response(code); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_GET(self): self.send(200, {"data": [{"id": "assay/model", "context_length": 400_000 if "/gpt5-" in self.path else 128_000}]})
    def do_POST(self):
        op = self.path.split("/")[1]; S = OPS[op]; log = f"{work}/{op}/log"; refuse = 128_000 if op.startswith("refuse") else 0
        raw = self.rfile.read(int(self.headers["content-length"])); req = json.loads(raw); msgs = req["messages"]
        S["n"] += 1; t = tokens(req)
        users = [text_of(m) for m in msgs if m["role"] == "user"]
        save = any(u.startswith("[Context reset]") for u in users[-2:])
        row = {"n": S["n"], "bytes": len(raw), "tokens": t, "save": save, "stubs": sum(text_of(m).count("[littleguy hid this result") for m in msgs if m["role"] == "tool")}
        open(log, "a").write(json.dumps(row) + "\n")
        if refuse and t["o200k"] > refuse:
            return self.send(400, {"error": {"message": f"This model's maximum context length is {refuse} tokens.", "type": "invalid_request_error", "code": "context_length_exceeded"}})
        if S["plan"] is None:
            u = next(u for u in users if "CHUNKS:" in u); S["plan"] = json.JSONDecoder().raw_decode(u.split("CHUNKS:", 1)[1])[0]
        text, calls = None, []
        def call(name, args): calls.append({"id": f"c{S['n']}", "type": "function", "function": {"name": name, "arguments": json.dumps(args)}})
        if save: call("save_progress", {"notes": f"Read {S['at']} chunks."})
        elif S["at"] < len(S["plan"]["chunks"]):
            o, l = S["plan"]["chunks"][S["at"]]; S["at"] += 1
            call("run_code", {"runtime": S["plan"]["runtime"], "code": f"tail -c +{o + 1} {S['plan']['file']} | head -c {l}"})
        else: text = "done"
        usage = {"prompt_tokens": t["o200k"], "completion_tokens": 5, "total_tokens": t["o200k"] + 5}; fin = "tool_calls" if calls else "stop"
        if not req.get("stream"):
            m = {"role": "assistant", "content": text}
            if calls: m["tool_calls"] = calls
            return self.send(200, {"id": "x", "object": "chat.completion", "model": req["model"], "choices": [{"index": 0, "message": m, "finish_reason": fin}], "usage": usage})
        self.send_response(200); self.send_header("content-type", "text/event-stream"); self.end_headers()
        d = {"role": "assistant"}
        if text: d["content"] = text
        if calls: d["tool_calls"] = [dict(c, index=0) for c in calls]
        for ch in [{"choices": [{"index": 0, "delta": d, "finish_reason": None}]}, {"choices": [{"index": 0, "delta": {}, "finish_reason": fin}]}, {"choices": [], "usage": usage}]:
            self.wfile.write(b"data: " + json.dumps(ch).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")
ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
