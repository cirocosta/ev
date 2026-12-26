from pathlib import Path
import collections, csv, statistics, subprocess, sys
root=Path(sys.argv[1]); workload={'classify':20_000_000,'effect':200_000,'dispatch':1_000_000,'structured_read':30_000,'cancelled':2_000_000}
rows=[]
for mode,n in workload.items():
    for v in ('base','head'):
        subprocess.run([str(root/'bin'/v),str(root/'fixture'),str(n//10),mode],check=True,stdout=subprocess.DEVNULL)
    for pair in range(6):
        for v in ('base','head') if pair%2==0 else ('head','base'):
            output=subprocess.check_output([str(root/'bin'/v),str(root/'fixture'),str(n),mode],text=True).strip()
            m,num,elapsed,checksum,size=output.split()
            assert m==mode and int(num)==n
            rows.append((mode,pair,v,n,int(elapsed),int(checksum),int(size)))
            print(pair,v,output,flush=True)
with (root/'bench-results.tsv').open('w') as o:
    w=csv.writer(o,delimiter='\t'); w.writerow(('mode','pair','revision','iterations','elapsed_ns','checksum','toolset_bytes')); w.writerows(rows)
for mode,n in workload.items():
    rr=[r for r in rows if r[0]==mode]
    assert len({r[-2] for r in rr})==1,(mode,rr)
    ts={v:[r[4]/n for r in rr if r[2]==v] for v in ('base','head')}
    x,y=(statistics.median(ts[v]) for v in ('base','head'))
    print(f'{mode}: median {x:.3f} -> {y:.3f} ns/op ({100*(y/x-1):+.2f}%), min-max base {min(ts["base"]):.3f}..{max(ts["base"]):.3f}, head {min(ts["head"]):.3f}..{max(ts["head"]):.3f}',flush=True)
print('ToolSet bytes:',sorted({(r[2],r[-1]) for r in rows}))
