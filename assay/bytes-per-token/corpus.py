# NON-PRODUCTION. NEVER MERGE. Builds the corpora: python3 corpus.py <repo> <man root> <csv dir> <out>
import base64, glob, gzip, os, random, re, subprocess, sys
repo, man, csvs, out = sys.argv[1:]
os.makedirs(out, exist_ok=True)
R = random.Random(0)
def files(pat):
    fs = sorted(glob.glob(pat, recursive=True)); R.shuffle(fs); return fs
def join(fs): return "\n".join(open(f, encoding="utf8", errors="ignore").read() for f in fs)
def sh(cmd): return subprocess.run(cmd, shell=True, cwd=repo, capture_output=True, text=True, errors="ignore").stdout
def roff(lang):
    t = []
    for f in files(f"{man}/{lang}/usr/share/man/**/*.gz"):
        if os.path.islink(f): continue
        for line in gzip.open(f, "rt", encoding="utf8", errors="ignore"):
            if line.startswith((".\\\"", "'")): continue
            line = re.sub(r"^\.\s*[A-Za-z]+\s?", "", line)
            line = re.sub(r"\\f(\(..|\[.*?\]|.)|\\s[-+]?\d", "", line).replace("\\-", "-").replace("\\&", "").replace("\\", "")
            # Keep a line only when it holds words of the language.
            if sum(ord(c) > 0x3ff for c in line) >= len(line.strip()) * 0.3 and line.strip(): t.append(line)
    return "".join(t)
nums = "\n".join((gzip.open(f, "rt") if f.endswith("gz") else open(f)).read()
                 for f in sorted(glob.glob(csvs + "/*.csv*")))
MAXB = 4_000_000
C = {
 "prose-en": join(files(repo + "/docs/adr/*.md")),
 "rust": join(files(repo + "/crates/**/*.rs")),
 "lockfile": open(repo + "/Cargo.lock").read(),
 "json": sh("cargo metadata --format-version 1 --offline"),
 "csv": nums,
 "git-log": sh("git log --stat -n 3000"),
 "ls": sh("ls -lR ~/.cargo/registry/src"),
 "zh": roff("zh"), "ja": roff("ja"), "ru": roff("ru"),
 "x-base64": base64.encodebytes(R.randbytes(1_500_000)).decode(),
 "x-hexdump": sh("head -c 600000 $(readlink -f /usr/bin/python3) | od -A x -t x1z"),
}
for k, v in C.items():
    b = v.encode()[:MAXB].decode(errors="ignore")
    open(f"{out}/{k}", "w").write(b)
    print(k, len(b.encode()))
