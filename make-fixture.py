from pathlib import Path
import sys
r=Path(sys.argv[1]);r.mkdir()
for i in range(16):
 p=r/f'd{i:02d}';p.mkdir()
 for j in range(32):
  (p/f'f{j:02d}').write_bytes(bytes([i,j])*2048)
(r/'ignored').mkdir(); (r/'ignored'/'skip').write_text('skip')
(r/'inside').symlink_to('d00/f00')
(r/'.git'/'refs'/'heads').mkdir(parents=True); (r/'.git'/'objects').mkdir();(r/'.git'/'refs'/'heads'/'main').write_text('reference'); (r/'.git'/'objects'/'obj').write_text('object')
