from pathlib import Path
import csv,hashlib,statistics,subprocess,sys
r=Path(sys.argv[1]); n=50
for v in ['base','head']:
 subprocess.run([str(r/'bin'/v), str(r/'fixture'), '1', str(r/(v+'.tar'))],check=True)
 subprocess.run([str(r/'bin'/v), str(r/'fixture'), '5'],check=True,stdout=subprocess.DEVNULL)
a,b=[(r/(v+'.tar')).read_bytes() for v in ['base','head']]
assert a==b
print('Exact archive parity:',len(a),'bytes, SHA256',hashlib.sha256(a).hexdigest(),flush=True)
rows=[]
for pair in range(6):
 for v in ['base','head'] if pair%2==0 else ['head','base']:
  count,ns=map(int,subprocess.check_output([str(r/'bin'/v),str(r/'fixture'),str(n)],text=True).split()); assert count==n
  rows.append((pair,v,n,ns)); print(pair,v,n,ns,flush=True)
with (r/'bench-results.tsv').open('w') as f:
 w=csv.writer(f,delimiter='\t');w.writerow(['pair','revision','iterations','elapsed_ns']);w.writerows(rows)
res={v:[x[3]/n/1e6 for x in rows if x[1]==v] for v in ['base','head']}
a,b={v:statistics.median(res[v]) for v in ['base','head']}.values()
print(f'Median ms/export {a:.3f} -> {b:.3f}, {100*(b/a-1):+.2f}%; ranges base {min(res["base"]):.3f}..{max(res["base"]):.3f}, head {min(res["head"]):.3f}..{max(res["head"]):.3f}')
