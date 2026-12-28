# NON-PRODUCTION. NEVER MERGE. Runs the ops and prints one JSON row each.
# python3 run.py <lg> <corpus dir> <vocab dir> <work dir> <arm> <classes,> <first seed> <last seed>
# arm: ship | two | gpt5 | refuse
import concurrent.futures as cf, json, math, os, random, shutil, socket, subprocess, sys, time
lg, corpus, vocab, work, arm, classes, s0, s1 = sys.argv[1:]
here = os.path.dirname(os.path.abspath(__file__))
W = 400_000 if arm == "gpt5" else 128_000
CAP = W * 3
def plan(cls, seed):
    b = open(f"{corpus}/{cls}", "rb").read(); r = random.Random(f"{cls}{seed}"); out, total = [], 0
    def edge(i):
        while i < len(b) and b[i] & 0xC0 == 0x80: i += 1
        return i
    at = r.randrange(len(b))
    while total < 2 * CAP:
        n = int(math.exp(r.uniform(math.log(4096), math.log(61440))))
        if at + 4096 > len(b): at = 0
        a = edge(at); z = edge(min(a + n, len(b))); out.append([a, z - a]); total += z - a; at = z
    return {"file": f"{corpus}/{cls}", "runtime": "bash", "chunks": out}
def one(cls, seed):
    d = f"{work}/{arm}-{cls}-{seed}"; shutil.rmtree(d, ignore_errors=True); os.makedirs(d + "/w")
    cap = f"max_request_bytes = {W * 2}\n" if arm == "two" else ""
    open(d + "/lg.toml", "w").write(f'owner = "lg"\n{cap}[sandbox]\nbackend = "host"\nwork_dir = "{d}/w"\nnetwork = true\napprove = "dangerous"\n[memory]\nenabled = false\n[tools]\nfiles = false\n')
    env = {k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")} | {"OPENROUTER_API_KEY": "fake", "NO_PROXY": "127.0.0.1", "HOME": d}
    p = subprocess.run([lg, "run", "--config", d + "/lg.toml", "--model", "openrouter", "--base-url", f"http://127.0.0.1:{PORT}/{arm}-{cls}-{seed}", "--model-name", "assay/model", "--timeout", "540", "-"],
                           input="Read each chunk. CHUNKS:" + json.dumps(plan(cls, seed)), capture_output=True, text=True, env=env, cwd=d + "/w")
    rows = [json.loads(l) for l in open(d + "/log")]
    open(d + "/err", "w").write(p.stderr)
    peak = {t: max(r["tokens"][t] for r in rows) for t in rows[0]["tokens"]}
    top = max(rows, key=lambda r: r["tokens"]["o200k"])
    return {"arm": arm, "class": cls, "seed": seed, "exit": p.returncode, "out": p.stdout.strip()[-200:], "err": p.stderr.strip()[-200:] if p.returncode else "",
            "requests": len(rows), "saves": sum(r["save"] for r in rows), "peak_tokens": peak, "peak_bytes": max(r["bytes"] for r in rows),
            "bpt_at_peak": round(top["bytes"] / top["tokens"]["o200k"], 2), "first_over": {t: next((r["n"] for r in rows if r["tokens"][t] > (272_000 if arm == "gpt5" else W)), None) for t in peak}}
s = socket.socket(); s.bind(("127.0.0.1", 0)); PORT = s.getsockname()[1]; s.close()
os.makedirs(work, exist_ok=True)
fake = subprocess.Popen([sys.executable, here + "/fake.py", str(PORT), vocab, work], stderr=open(f"{work}/fake-{PORT}.err", "w"))
for _ in range(600):
    try: socket.create_connection(("127.0.0.1", PORT)).close(); break
    except OSError: time.sleep(0.1)
with cf.ThreadPoolExecutor(4) as ex:
    for f in cf.as_completed([ex.submit(one, c, s) for s in range(int(s0), int(s1) + 1) for c in classes.split(",")]): print(json.dumps(f.result()), flush=True)
fake.kill()
