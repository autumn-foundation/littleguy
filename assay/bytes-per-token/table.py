# NON-PRODUCTION. NEVER MERGE. python3 table.py <window> <file.jsonl>...
import collections, json, sys
W = int(sys.argv[1]); g = collections.defaultdict(list)
for f in sys.argv[2:]:
    for l in open(f): r = json.loads(l); g[r["class"]].append(r)
T = ["o200k", "cl100k", "tekken", "deepseek"]
print("| class | ops | " + " | ".join(f"{t} lost" for t in T) + " | peak % of window, " + "/".join(T) + " | o200k bytes a token at peak | resets an op |"); print("|---" * 9 + "|")
for c, rs in g.items():
    print(f"| {c} | {len(rs)} | " + " | ".join(str(sum(r['peak_tokens'][t] > W for r in rs)) for t in T) + " | " + " / ".join(f"{100*max(r['peak_tokens'][t] for r in rs)/W:.0f}" for t in T)
          + f" | {min(r['bpt_at_peak'] for r in rs)} to {max(r['bpt_at_peak'] for r in rs)} | {sum(r['saves'] for r in rs)/len(rs):.1f} |" + ("" if all(r['exit'] == 0 for r in rs) else " EXIT"))
