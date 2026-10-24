//! Verify portable worker identity independently of its content address.
use std::io::Read as _;
use std::path::Path;

use object::read::elf::ProgramHeader as _;
use object::read::macho::LoadCommandVariant;
use object::{Architecture, Object as _, ObjectKind};

use super::regular;
use crate::Error;

const MAX_WORKER_BYTES: u64 = 256 << 20;

/// Rejects a native executable mislabeled as a foreign worker. Linux workers
/// must be static, while macOS workers may link only system libraries and must
/// support macOS 13.0. This does not replace execution on the target platform.
pub fn verify_target(path: &Path, target: &str) -> Result<(), Error> {
    let (os, arch) = target
        .split_once('-')
        .filter(|(os, arch)| super::target(os, arch))
        .ok_or_else(|| Error("unsupported worker target".into()))?;
    let mut bytes = Vec::new();
    regular(path)?
        .take(MAX_WORKER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_WORKER_BYTES {
        return Err(Error("worker executable exceeds 256 MiB".into()));
    }
    let file = object::File::parse(bytes.as_slice())
        .map_err(|error| Error(format!("invalid worker executable: {error}")))?;
    let expected = match arch {
        "amd64" => Architecture::X86_64,
        "arm64" => Architecture::Aarch64,
        _ => unreachable!("validated target"),
    };
    if file.architecture() != expected || !file.is_64() || !file.is_little_endian() {
        return Err(Error(format!(
            "worker executable architecture does not match {target}"
        )));
    }
    if !matches!(file.kind(), ObjectKind::Executable | ObjectKind::Dynamic) {
        return Err(Error(
            "worker must be an executable, not an object or archive".into(),
        ));
    }
    match (os, &file) {
        ("linux", object::File::Elf64(elf)) => {
            if file.entry() == 0 || elf.elf_program_headers().is_empty() {
                return Err(Error("Linux worker has no executable entry point".into()));
            }
            if elf
                .elf_program_headers()
                .iter()
                .any(|header| header.p_type(elf.endian()) == object::elf::PT_INTERP)
            {
                return Err(Error(
                    "Linux workers must be static musl executables without a dynamic interpreter"
                        .into(),
                ));
            }
            Ok(())
        }
        ("darwin", object::File::MachO64(macho)) => verify_macos(macho, file.kind()),
        _ => Err(Error(format!(
            "worker executable format does not match {target}"
        ))),
    }
}

fn verify_macos(
    macho: &object::read::macho::MachOFile64<'_>,
    kind: ObjectKind,
) -> Result<(), Error> {
    if kind != ObjectKind::Executable {
        return Err(Error(
            "macOS worker must be an executable, not a library".into(),
        ));
    }
    let endian = macho.endian();
    let mut minimum = None;
    let mut commands = macho
        .macho_load_commands()
        .map_err(|error| Error(error.to_string()))?;
    while let Some(command) = commands.next().map_err(|error| Error(error.to_string()))? {
        match command
            .variant()
            .map_err(|error| Error(error.to_string()))?
        {
            LoadCommandVariant::BuildVersion(version) => {
                if version.platform.get(endian) != object::macho::PLATFORM_MACOS {
                    return Err(Error("worker targets a non-macOS Apple platform".into()));
                }
                minimum = Some(version.minos.get(endian));
            }
            LoadCommandVariant::VersionMin(version) => {
                if command.cmd() != object::macho::LC_VERSION_MIN_MACOSX {
                    return Err(Error("worker targets a non-macOS Apple platform".into()));
                }
                minimum = Some(version.version.get(endian));
            }
            LoadCommandVariant::Dylib(library) => {
                let name = command
                    .string(endian, library.dylib.name)
                    .map_err(|error| Error(error.to_string()))?;
                if !name.starts_with(b"/usr/lib/") && !name.starts_with(b"/System/Library/") {
                    return Err(Error(
                        "macOS worker links a non-system dynamic library".into(),
                    ));
                }
            }
            LoadCommandVariant::Rpath(_) | LoadCommandVariant::DyldEnvironment(_) => {
                return Err(Error(
                    "macOS worker carries a runtime library search override".into(),
                ));
            }
            _ => {}
        }
    }
    match minimum {
        Some(version) if version <= 13 << 16 && version > 0 => Ok(()),
        _ => Err(Error(
            "macOS worker must declare a deployment target of 13.0 or older".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf(machine: u16, interpreter: bool) -> Vec<u8> {
        let mut bytes = vec![0_u8; 120];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&2_u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes[20..24].copy_from_slice(&1_u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&0x0040_0078_u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&64_u64.to_le_bytes());
        bytes[52..54].copy_from_slice(&64_u16.to_le_bytes());
        bytes[54..56].copy_from_slice(&56_u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&1_u16.to_le_bytes());
        bytes[64..68].copy_from_slice(&(if interpreter { 3_u32 } else { 1 }).to_le_bytes());
        bytes
    }
    #[test]
    fn rejects_wrong_architecture_dynamic_linux_and_non_executables() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("worker");
        std::fs::write(&path, elf(62, false)).unwrap();
        verify_target(&path, "linux-amd64").unwrap();
        assert!(verify_target(&path, "linux-arm64").is_err());
        assert!(verify_target(&path, "darwin-amd64").is_err());
        let mut library = elf(62, false);
        library[24..32].fill(0);
        std::fs::write(&path, library).unwrap();
        assert!(verify_target(&path, "linux-amd64").is_err());
        std::fs::write(&path, elf(62, true)).unwrap();
        assert!(verify_target(&path, "linux-amd64").is_err());
        std::fs::write(&path, b"not an executable").unwrap();
        assert!(verify_target(&path, "linux-amd64").is_err());
    }
}
