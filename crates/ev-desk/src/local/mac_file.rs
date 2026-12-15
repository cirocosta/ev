use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

unsafe extern "C" {
    fn acl_init(count: libc::c_int) -> *mut libc::c_void;
    fn acl_set_fd(fd: libc::c_int, acl: *mut libc::c_void) -> libc::c_int;
    fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
}

/// Copies the source's extended attributes and ACL between open files.
pub fn copy_file_attributes(source: &File, destination: &File) -> io::Result<()> {
    // Both descriptors are borrowed for the call, and a null state uses
    // copyfile's defaults. Copying metadata does not replace the data fork.
    let result = unsafe {
        libc::fcopyfile(
            source.as_raw_fd(),
            destination.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Removes the ACL from an open file.
pub fn clear_file_acl(file: &File) -> io::Result<()> {
    // An empty ACL removes the entries. The allocation is owned here, and
    // both it and the borrowed descriptor live through acl_set_fd.
    let acl = unsafe { acl_init(0) };
    if acl.is_null() {
        return Err(io::Error::last_os_error());
    }
    let result = if unsafe { acl_set_fd(file.as_raw_fd(), acl) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    };
    unsafe { acl_free(acl) };
    result
}

/// Sets the BSD file flags of an open file.
pub fn set_file_flags(file: &File, flags: u32) -> io::Result<()> {
    // The descriptor lives through the call. The kernel validates the flags.
    if unsafe { libc::fchflags(file.as_raw_fd(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
