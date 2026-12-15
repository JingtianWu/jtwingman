//! JT.app and what it runs for the desktop, as the backend knows them: JT.app owns the driver's
//! daemon and the desktop helper, so macOS counts what they do as JT's own, and, once attached,
//! names itself and where each listens over its connection; when that connection closes the
//! backend forgets them all. A backend that outlives JT.app so knows when
//! the desktop is out of reach, and which process is JT, rather than reading them from its
//! environment at start. It also knows, as the driver does, when the Mac is locked: the driver
//! then refuses every input.

use std::sync::Mutex;
use std::sync::PoisonError;

/// The attached JT.app: the connection that named it, itself, and its driver's and desktop
/// helper's sockets.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Attached {
    owner: u64,
    host: Host,
    socket: Option<String>,
    helper_socket: Option<String>,
}

/// JT.app as it names itself on attaching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub bundle_id: String,
    pub pid: u32,
}

static ATTACHED: Mutex<Option<Attached>> = Mutex::new(None);

fn attached() -> std::sync::MutexGuard<'static, Option<Attached>> {
    ATTACHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// JT.app, `host`, attached over connection `owner`, and its driver listens on `socket`, if it
/// runs one; it replaces any earlier.
pub fn attach(owner: u64, host: Host, socket: Option<String>) {
    *attached() = Some(Attached {
        owner,
        host,
        socket,
        helper_socket: None,
    });
}

/// The JT.app attached over connection `owner` runs the desktop helper (`jt-desktop`), which
/// listens on `socket`. Nothing is kept when another connection attached since.
pub fn attach_helper(owner: u64, socket: String) {
    if let Some(attached) = attached()
        .as_mut()
        .filter(|attached| attached.owner == owner)
    {
        attached.helper_socket = Some(socket);
    }
}

/// Connection `owner` closed: the JT.app and driver it named are out of reach. What a later
/// connection named stays.
pub fn detach(owner: u64) {
    let mut attached = attached();
    if attached
        .as_ref()
        .is_some_and(|attached| attached.owner == owner)
    {
        *attached = None;
    }
}

/// Where the attached driver listens; `None` while no JT.app has named one.
pub fn socket() -> Option<String> {
    attached()
        .as_ref()
        .and_then(|attached| attached.socket.clone())
}

/// Where the attached JT.app's desktop helper listens; `None` while no JT.app has named one.
pub fn helper_socket() -> Option<String> {
    attached()
        .as_ref()
        .and_then(|attached| attached.helper_socket.clone())
}

/// The attached JT.app; `None` while none is attached.
pub fn host() -> Option<Host> {
    attached().as_ref().map(|attached| attached.host.clone())
}

/// What the lock state reads in place of the session's own flag, while a test sets it.
static LOCKED_FOR_TESTS: Mutex<Option<bool>> = Mutex::new(None);

/// Whether the Mac is locked or showing the screen saver, so the driver would send input to the
/// lock screen and refuses it. Read fresh on every call, as the lock changes at any time.
pub fn screen_locked() -> bool {
    if let Some(locked) = *LOCKED_FOR_TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
    {
        return locked;
    }
    session_screen_locked()
}

/// Has `screen_locked` read `locked` instead of the session's flag, so tests never depend on the
/// real Mac's lock; `None` reads the flag again.
pub fn set_screen_locked(locked: Option<bool>) {
    *LOCKED_FOR_TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = locked;
}

/// The key of the login session's lock flag in its window-server dictionary.
#[cfg(target_os = "macos")]
const SCREEN_IS_LOCKED: &str = "CGSSessionScreenIsLocked";

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> core_foundation::dictionary::CFDictionaryRef;
}

/// The session's lock flag. It covers a manual lock, the screen saver and the lock when the
/// display dims, and needs no grant.
#[cfg(target_os = "macos")]
fn session_screen_locked() -> bool {
    use core_foundation::base::TCFType;
    use core_foundation::dictionary::CFDictionary;

    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if raw.is_null() {
        return lock_flag(None);
    }
    // The "Copy" function returns a reference this side now owns.
    let session: CFDictionary = unsafe { CFDictionary::wrap_under_create_rule(raw) };
    lock_flag(Some(&session))
}

#[cfg(not(target_os = "macos"))]
fn session_screen_locked() -> bool {
    false
}

/// Whether the window-server session dictionary `session` says the screen is locked. With no
/// session (no window server) or no flag, which is how an unlocked session reports itself, it is
/// not.
#[cfg(target_os = "macos")]
fn lock_flag(session: Option<&core_foundation::dictionary::CFDictionary>) -> bool {
    use core_foundation::base::CFType;
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;

    let Some(session) = session else {
        return false;
    };
    let key = CFString::from_static_string(SCREEN_IS_LOCKED);
    let Some(value) = session.find(key.as_CFTypeRef() as *const _) else {
        return false;
    };
    let value = unsafe { CFType::wrap_under_get_rule(*value as _) };
    if let Some(flag) = value.downcast::<CFBoolean>() {
        return flag.into();
    }
    value
        .downcast::<CFNumber>()
        .and_then(|number| number.to_i64())
        .is_some_and(|number| number != 0)
}

#[cfg(test)]
#[path = "desktop_driver_tests.rs"]
mod tests;
