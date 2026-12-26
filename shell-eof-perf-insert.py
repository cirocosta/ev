from pathlib import Path
import sys
p=Path("crates/ev-tools/src/shell.rs")
s=p.read_text()
probe=Path(sys.argv[1]).read_text()
head=sys.argv[2]=="head"
probe=probe.replace("__MODE_ARG__",", machine" if head else "")
probe=probe.replace("__MANAGER__", "if machine { Manager::for_machine_output(environment.clone()) } else { Manager::new(environment.clone()) }" if head else "{ assert!(!machine); Manager::new(environment.clone()) }")
probe=probe.replace("__OUTPUT_PENDING__","|| (machine && observation.output_end == OutputEnd::Pending)" if head else "")
probe=probe.replace("__OUTPUT_ASSERT__","if machine { assert_eq!(observation.output_end, OutputEnd::Eof); assert!(!observation.invalid_utf8); }" if head else "")
i=s.rfind("}")
p.write_text(s[:i]+probe+s[i:])
