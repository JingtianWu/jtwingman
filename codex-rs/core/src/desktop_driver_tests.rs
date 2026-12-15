use pretty_assertions::assert_eq;

use super::*;
use crate::tools::app_scope::JtApp;

fn jt_app(pid: u32) -> Host {
    Host {
        bundle_id: "com.jtwingman.jt".to_string(),
        pid,
    }
}

// The state is the process's, so one test walks every step in order.
#[test]
fn jt_app_and_its_driver_are_known_from_its_attach_until_its_own_connection_closes() {
    attach(7, jt_app(4242), Some("/data/cua/driver.sock".to_string()));
    let attached = (host(), socket());
    // The self-target guard knows JT from the attach, not from the backend's environment.
    let guarded = JtApp::current();
    // Another connection closing does not take them away.
    detach(8);
    let others_closed = (host(), socket());
    // A later JT.app names itself and its driver again; the earlier connection closing leaves
    // them.
    attach(9, jt_app(5151), Some("/data/cua/driver-2.sock".to_string()));
    detach(7);
    let reattached = (host(), socket());
    // A JT.app that runs no driver is still known.
    attach(10, jt_app(6161), /*socket*/ None);
    let without_driver = (host(), socket());
    detach(10);
    let closed = (host(), socket());
    let unguarded = JtApp::current();

    assert_eq!(
        [attached, others_closed, reattached, without_driver, closed],
        [
            (
                Some(jt_app(4242)),
                Some("/data/cua/driver.sock".to_string())
            ),
            (
                Some(jt_app(4242)),
                Some("/data/cua/driver.sock".to_string())
            ),
            (
                Some(jt_app(5151)),
                Some("/data/cua/driver-2.sock".to_string())
            ),
            (Some(jt_app(6161)), None),
            (None, None),
        ]
    );
    assert_eq!(
        [guarded, unguarded],
        [
            JtApp::new(Some("com.jtwingman.jt".to_string()), Some(4242)),
            JtApp::new(/*bundle_id*/ None, /*pid*/ None),
        ]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn the_lock_flag_is_read_from_the_session_dictionary() {
    use core_foundation::base::CFType;
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;

    let session = |pairs: &[(&str, CFType)]| {
        let pairs = pairs
            .iter()
            .map(|(key, value)| (CFString::new(key).as_CFType(), value.clone()))
            .collect::<Vec<_>>();
        CFDictionary::from_CFType_pairs(&pairs).to_untyped()
    };
    let locked = session(&[
        (
            "kCGSSessionOnConsoleKey",
            CFBoolean::true_value().as_CFType(),
        ),
        (
            "CGSSessionScreenIsLocked",
            CFBoolean::true_value().as_CFType(),
        ),
    ]);
    let unlocked = session(&[(
        "CGSSessionScreenIsLocked",
        CFBoolean::false_value().as_CFType(),
    )]);
    let locked_as_number = session(&[(
        "CGSSessionScreenIsLocked",
        CFNumber::from(1_i32).as_CFType(),
    )]);
    let unlocked_as_number = session(&[(
        "CGSSessionScreenIsLocked",
        CFNumber::from(0_i32).as_CFType(),
    )]);
    let absent = session(&[(
        "kCGSSessionOnConsoleKey",
        CFBoolean::true_value().as_CFType(),
    )]);

    assert_eq!(
        [
            lock_flag(Some(&locked)),
            lock_flag(Some(&unlocked)),
            lock_flag(Some(&locked_as_number)),
            lock_flag(Some(&unlocked_as_number)),
            lock_flag(Some(&absent)),
            lock_flag(None),
        ],
        [true, false, true, false, false, false]
    );
}
