//! A macOS account's password, checked by Open Directory as the login window checks it (docs/MACOS.md): the lock
//! screen's gate and the login window (as on Windows and Linux, a viewer gives that Mac's password before it sees or
//! operates the locked screen). The authentication search node finds the account wherever it lives (this Mac, a
//! directory server); the record's own password check counts failures as the login window's would.

use std::ffi::c_void;

type Object = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        allocator: Object,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> Object;
    fn CFRelease(object: Object);
}

#[link(name = "OpenDirectory", kind = "framework")]
unsafe extern "C" {
    static kODSessionDefault: Object;
    fn ODNodeCreateWithNodeType(
        allocator: Object,
        session: Object,
        node_type: u32,
        error: *mut Object,
    ) -> Object;
    fn ODNodeCopyRecord(
        node: Object,
        record_type: Object,
        name: Object,
        attributes: Object,
        error: *mut Object,
    ) -> Object;
    fn ODRecordVerifyPassword(record: Object, password: Object, error: *mut Object) -> u8;
}

/// kODNodeTypeAuthentication: the search node the login window authenticates through.
const AUTHENTICATION_NODE: u32 = 0x2201;
const UTF8: u32 = 0x0800_0100;

/// A Core Foundation object, released when dropped (null: none).
struct Owned(Object);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn string(text: &str) -> Owned {
    Owned(unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            text.as_ptr(),
            text.len() as isize,
            UTF8,
            0,
        )
    })
}

/// Whether `password` is the password of the account `user` (its short name). An error when the account cannot be
/// found or Open Directory cannot be asked; a wrong password is Ok(false).
pub fn password_ok(user: &str, password: &str) -> Result<bool, String> {
    if user.is_empty() || user.contains('\0') || password.contains('\0') {
        return Ok(false);
    }
    let mut error: Object = std::ptr::null();
    let node = Owned(unsafe {
        ODNodeCreateWithNodeType(
            std::ptr::null(),
            kODSessionDefault,
            AUTHENTICATION_NODE,
            &mut error,
        )
    });
    let _ = Owned(error);
    if node.0.is_null() {
        return Err("Open Directory's authentication node cannot be opened".into());
    }
    let (kind, name) = (string("dsRecTypeStandard:Users"), string(user));
    if kind.0.is_null() || name.0.is_null() {
        return Err("Open Directory: the account's name".into());
    }
    let mut error: Object = std::ptr::null();
    let record =
        Owned(unsafe { ODNodeCopyRecord(node.0, kind.0, name.0, std::ptr::null(), &mut error) });
    let _ = Owned(error);
    if record.0.is_null() {
        return Err(format!("Open Directory has no account {user}"));
    }
    let secret = string(password);
    if secret.0.is_null() {
        return Ok(false);
    }
    let mut error: Object = std::ptr::null();
    let right = unsafe { ODRecordVerifyPassword(record.0, secret.0, &mut error) } != 0;
    let _ = Owned(error);
    Ok(right)
}
