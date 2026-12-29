"""Does a ranking of files made from the past say where corrections land next?

Usage: python3 fixes.py CLONE...   (bare clones with `--filter=blob:none` are enough)

Stands at three past dates in each repository, ranks its files by what was known then, and counts
the commits of the next 180 days that say they fix something. A ranking scores the share it caught
with its first 20 files, of what the best possible 20 would have caught. The brief uses `decay180`;
the design notes have the results.
"""
import collections, math, re, subprocess, sys
DAY = 86400
FIX = re.compile(r"\b(fix(e[sd]|ing)?|bug(fix)?|hotfix|revert(s|ed)?|regression|broken|crash(es)?|panic|race|deadlock|leak)\b", re.I)
CODE = re.compile(r"\.(go|py|rs|ts|tsx|js|jsx|java|kt|scala|c|cc|cpp|h|cs|rb|svelte|vue)$")
SKIP = re.compile(r"(^|/)(test|tests|testdata|e2e|vendor|node_modules|examples?|docs?|fixtures|mocks?|generated)/|_test\.|\.test\.|\.spec\.|(^|/)test_|\.pb\.|_pb2|zz_generated|\.d\.ts$|\.lock$", re.I)
def log(repo):
    raw = subprocess.run(["git", "-C", repo, "log", "--no-merges", "--no-renames", "--name-status", "--format=%x01%ct%x02%an%x02%s"], capture_output=True).stdout.decode("utf8", "replace")
    out = []
    for block in raw.split("\x01")[1:]:
        head, _, rest = block.partition("\n")
        t, who, subject = head.split("\x02", 2)
        if "[bot]" in who or "bot" in who.lower().split("-"): continue
        files = [l.split("\t", 1) for l in rest.split("\n") if "\t" in l]
        files = [(s, p) for s, p in files if CODE.search(p) and not SKIP.search(p)]
        if files: out.append((int(t), who, bool(FIX.search(subject)), files))
    return out
def features(past, t0):
    f = collections.defaultdict(lambda: collections.defaultdict(float)); who = collections.defaultdict(set); gone = set()
    seen = set()
    for t, a, fix, files in past:  # newest first
        n = len(files)
        for s, p in files:
            if p not in seen:
                seen.add(p)
                if s == "D": gone.add(p)
            if n > 50: continue
            x = f[p]; age = (t0 - t) / DAY
            x["commits"] += 1; x["recent180"] += age < 180; x["recent90"] += age < 90
            x["decay90"] += 0.5 ** (age / 90); x["decay180"] += 0.5 ** (age / 180); x["decay365"] += 0.5 ** (age / 365)
            x["fixes"] += fix; x["fix90"] += fix * 0.5 ** (age / 90); x["fix180"] += fix * 0.5 ** (age / 180); x["fix365"] += fix * 0.5 ** (age / 365)
            who[p].add(a)
    for p in who: f[p]["authors"] = len(who[p])
    for p in f:
        x = f[p]
        x["mix"] = x["fix180"] + 0.25 * x["decay180"]; x["mix365"] = x["fix365"] + 0.25 * x["decay365"]
        x["rate"] = x["fix180"] ** 2 / (x["decay180"] + 1)
    return {p: x for p, x in f.items() if p not in gone}
names = ["commits", "recent180", "decay90", "decay180", "decay365", "fixes", "fix90", "fix180", "fix365", "authors", "mix", "mix365", "rate"]
total = collections.defaultdict(list); wins = collections.Counter()
runs = 0
for repo in sys.argv[1:]:
    all_ = log(repo)
    if not all_: continue
    last = all_[0][0]
    for back in (180, 540, 900):
        t0 = last - back * DAY
        past = [c for c in all_ if c[0] <= t0]; nxt = [c for c in all_ if t0 < c[0] <= t0 + 180 * DAY and c[2] and len(c[3]) <= 50]
        if len(past) < 500 or len(nxt) < 40: continue
        x = features(past, t0)
        hits = collections.Counter(p for c in nxt for _, p in c[3] if p in x)
        best = sum(n for _, n in hits.most_common(20)) or 1
        runs += 1
        got = {}
        for n in names:
            top = sorted(x, key=lambda p: (-x[p][n], p))[:20]
            got[n] = sum(hits[p] for p in top) / best
            total[n].append(got[n]); 
        for n in names: wins[n] += got[n] > got["commits"]
print("runs", runs)
for n in names: print(f"{n:10} {sum(total[n])/len(total[n]):.3f}  beats commits in {wins[n]}")
