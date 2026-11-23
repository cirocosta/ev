//! Subscription dictation and bounded local audio capture.

pub mod audio;
pub mod dictate;
pub mod transcription;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
mod context;
pub mod controller;
pub mod media;
pub mod owner;
pub mod realtime;
mod tracker;

#[cfg(any(target_os = "macos", test))]
fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}
#[cfg(all(test, unix))]
mod scratch_permissions_test {
    #[test]
    fn native_artifacts_have_private_parent_directory() {
        use std::os::unix::fs::PermissionsExt;
        let directory = super::private_tempdir().unwrap();
        assert_eq!(
            std::fs::metadata(directory.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;
