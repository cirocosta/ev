use super::literal_alias;
use nix::fcntl::{OFlag, open};
use nix::sys::stat::Mode;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alias {
    pub host: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aliases {
    pub aliases: Vec<Alias>,
    pub warnings: Vec<String>,
}

/// Lists literal aliases without evaluating `Match`, `ProxyCommand` or expansion.
pub fn scan_aliases(paths: &[PathBuf], home: &Path) -> Aliases {
    let mut scanner = Scanner {
        output: Aliases {
            aliases: Vec::new(),
            warnings: vec![
                "Aliases are local config suggestions; conditional rules are not evaluated.".into(),
            ],
        },
        home,
        files: HashSet::new(),
        hosts: HashSet::new(),
        bytes: 0,
    };
    for path in paths {
        scanner.file(path, 0);
    }
    scanner.output
}

struct Scanner<'a> {
    output: Aliases,
    home: &'a Path,
    files: HashSet<PathBuf>,
    hosts: HashSet<String>,
    bytes: u64,
}

impl Scanner<'_> {
    fn file(&mut self, path: &Path, depth: u32) {
        let path = path.to_path_buf();
        if self.files.contains(&path) {
            return;
        }
        if depth > 8 || self.files.len() >= 64 || self.bytes >= 2 << 20 {
            self.output
                .warnings
                .push("SSH config scan limit reached".into());
            return;
        }
        self.files.insert(path.clone());
        let Ok(fd) = open(
            &path,
            OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) else {
            return;
        };
        let file = File::from(fd);
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            self.output.warnings.push(format!(
                "Skipped non-regular SSH config: {}",
                path.display()
            ));
            return;
        }
        let mut reader = BufReader::new(file.take((2 << 20) - self.bytes));
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.by_ref().take(16_385).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.len() > 16_384 => {
                    self.output.warnings.push(format!(
                        "SSH config line exceeds scan limit: {}",
                        path.display()
                    ));
                    break;
                }
                Ok(_) => {
                    self.bytes += line.len() as u64;
                    self.line(&path, &line, depth);
                    if self.bytes >= 2 << 20 {
                        break;
                    }
                }
            }
        }
    }

    // lines stay bytes, so an Include path keeps names that are not UTF-8.
    fn line(&mut self, path: &Path, line: &[u8], depth: u32) {
        let line = line.trim_ascii();
        let end = line
            .iter()
            .position(|b| matches!(b, b' ' | b'=' | b'\t'))
            .unwrap_or(line.len());
        let key = &line[..end];
        if !key.eq_ignore_ascii_case(b"host") && !key.eq_ignore_ascii_case(b"include") {
            return;
        }
        let rest = line[end..].trim_ascii();
        let rest = rest[rest.iter().take_while(|b| **b == b'=').count()..].trim_ascii();
        let Some(arguments) = fields(rest) else {
            self.output
                .warnings
                .push(format!("Unsupported SSH config syntax: {}", path.display()));
            return;
        };
        if key.eq_ignore_ascii_case(b"host") {
            for host in arguments {
                let Ok(host) = String::from_utf8(host.to_vec()) else {
                    continue;
                };
                if self.output.aliases.len() < 512
                    && literal_alias(&host)
                    && self.hosts.insert(host.clone())
                {
                    self.output.aliases.push(Alias {
                        host,
                        source: path.to_string_lossy().into_owned(),
                    });
                }
            }
        } else {
            for pattern in arguments {
                self.include(path, pattern, depth);
            }
        }
    }

    fn include(&mut self, source: &Path, pattern: &[u8], depth: u32) {
        if self.files.len() >= 64 || depth >= 8 {
            return;
        }
        if pattern
            .iter()
            .any(|b| matches!(b, b'$' | b'%' | b'`' | b'\\'))
        {
            self.output.warnings.push(format!(
                "Unsupported SSH Include expansion: {}",
                source.display()
            ));
            return;
        }
        let path = Path::new(OsStr::from_bytes(pattern));
        let pattern = if let Some(relative) = pattern.strip_prefix(b"~/") {
            self.home.join(OsStr::from_bytes(relative))
        } else if path.is_absolute() {
            path.to_path_buf()
        } else if source.starts_with("/etc/ssh") {
            Path::new("/etc/ssh").join(path)
        } else {
            self.home.join(".ssh").join(path)
        };
        for path in bounded_glob(&pattern) {
            self.file(&path, depth + 1);
        }
    }
}

fn bounded_glob(pattern: &Path) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/")];
    for component in pattern.components() {
        let segment = match component {
            // ".." is left to the file system, as ssh does: after a link it
            // leads out of the link's target, not back where it started.
            Component::ParentDir => {
                for path in &mut paths {
                    path.push("..");
                }
                continue;
            }
            Component::Normal(segment) => segment,
            _ => continue,
        };
        let text = segment.to_string_lossy();
        if !text.contains(['*', '?', '[']) {
            for path in &mut paths {
                path.push(segment);
            }
            continue;
        }
        let segment = text;
        let Ok(pattern) = glob::Pattern::new(&segment) else {
            return Vec::new();
        };
        let mut matched = Vec::new();
        for path in paths {
            let Ok(entries) = std::fs::read_dir(path) else {
                continue;
            };
            for entry in entries.flatten().take(512) {
                if pattern.matches(&entry.file_name().to_string_lossy()) {
                    matched.push(entry.path());
                    if matched.len() >= 64 {
                        break;
                    }
                }
            }
            if matched.len() >= 64 {
                break;
            }
        }
        matched.sort();
        paths = matched;
    }
    paths
}

fn fields(mut line: &[u8]) -> Option<Vec<&[u8]>> {
    let mut output = Vec::new();
    while let Some(&first) = line.first() {
        if first == b'#' {
            break;
        }
        let (token, rest) = if matches!(first, b'\'' | b'"') {
            let end = line[1..].iter().position(|b| *b == first)? + 1;
            let rest = &line[end + 1..];
            if rest
                .first()
                .is_some_and(|b| !matches!(b, b' ' | b'\t' | b'#'))
            {
                return None;
            }
            (&line[1..end], rest)
        } else {
            let end = line
                .iter()
                .position(|b| matches!(b, b' ' | b'\t' | b'#'))
                .unwrap_or(line.len());
            let token = &line[..end];
            if token.iter().any(|b| matches!(b, b'\\' | b'"' | b'\'')) {
                return None;
            }
            (token, &line[end..])
        };
        output.push(token);
        line = rest.trim_ascii();
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn includes_are_bounded_and_aliases_are_literal() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join(".ssh")).unwrap();
        let config = home.path().join(".ssh/config");
        fs::write(
            &config,
            "Host one *.example !excluded\nInclude '*.conf'\nMatch exec dangerous\nHost two\nInclude config\n",
        )
        .unwrap();
        fs::write(
            home.path().join(".ssh/extra.conf"),
            "Host three one user@host\n",
        )
        .unwrap();
        let output = scan_aliases(&[config], home.path());
        assert_eq!(
            output
                .aliases
                .iter()
                .map(|a| a.host.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "three", "user@host", "two"]
        );
    }

    #[test]
    fn parent_components_after_links_resolve_like_ssh() {
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir_all(ssh.join("real/sub")).unwrap();
        fs::write(ssh.join("real/linked.conf"), "Host linked\n").unwrap();
        fs::write(ssh.join("linked.conf"), "Host lexical\n").unwrap();
        // link/.. is real/, not .ssh/.
        std::os::unix::fs::symlink(ssh.join("real/sub"), ssh.join("link")).unwrap();
        let config = ssh.join("config");
        fs::write(&config, "Include link/../linked.conf\n").unwrap();
        let output = scan_aliases(&[config], home.path());
        let hosts: Vec<_> = output.aliases.iter().map(|a| a.host.as_str()).collect();
        assert_eq!(hosts, ["linked"]);
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "APFS rejects non-UTF-8 filenames before the scanner runs"
    )]
    fn includes_keep_non_utf8_paths() {
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let name = OsStr::from_bytes(b"caf\xe9.conf");
        fs::write(ssh.join(name), "Host latin\n").unwrap();
        let config = ssh.join("config");
        fs::write(&config, b"Include caf\xe9.conf\n").unwrap();
        let output = scan_aliases(&[config], home.path());
        let hosts: Vec<_> = output.aliases.iter().map(|a| a.host.as_str()).collect();
        assert_eq!(hosts, ["latin"]);
    }

    #[test]
    fn tokenizer_never_evaluates_shell_expansion() {
        assert!(fields(b"\"unfinished").is_none());
        assert!(fields(b"host\\escaped").is_none());
        assert_eq!(fields(b"'a b' # comment").unwrap(), vec![b"a b"]);
    }
}
