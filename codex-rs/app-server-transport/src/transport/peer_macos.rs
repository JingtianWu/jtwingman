//! The peer's audit token, and what Security.framework verifies about the code running under it.

use std::ffi::c_void;
use std::os::fd::RawFd;

use core_foundation::base::CFType;
use core_foundation::base::OSStatus;
use core_foundation::base::TCFType;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::dictionary::CFDictionaryRef;
use core_foundation::string::CFString;
use core_foundation::string::CFStringRef;
use security_framework::os::macos::code_signing::Flags;
use security_framework::os::macos::code_signing::GuestAttributes;
use security_framework::os::macos::code_signing::SecCode;
use security_framework::os::macos::code_signing::SecRequirement;

use super::OwnSignature;
use super::Signer;

/// `errSecCSUnsigned` in CSCommon.h.
const UNSIGNED: OSStatus = -67062;
/// `kSecCSSigningInformation` in SecStaticCode.h, which asks for the team among other things.
const SIGNING_INFORMATION: u32 = 1 << 1;
/// The requirement that any validly signed code meets.
const ANY_VALID_CODE: &str = "always";

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecCodeInfoIdentifier: CFStringRef;
    static kSecCodeInfoTeamIdentifier: CFStringRef;

    /// `code` is a `SecCodeRef` or a `SecStaticCodeRef`.
    fn SecCodeCopySigningInformation(
        code: *const c_void,
        flags: u32,
        information: *mut CFDictionaryRef,
    ) -> OSStatus;
}

/// An `audit_token_t`. It names one run of one program: unlike a process id, it isn't used again,
/// and it changes when the process executes another program.
pub(super) type AuditToken = [u32; 8];

pub(super) fn own_signature() -> OwnSignature {
    let Ok(code) = SecCode::for_self(Flags::NONE) else {
        return OwnSignature::Unverifiable;
    };
    match meets(&code, ANY_VALID_CODE) {
        Ok(()) => {}
        Err(err) if err.code() == UNSIGNED => return OwnSignature::NoTeam,
        Err(_) => return OwnSignature::Unverifiable,
    }
    match claims(&code) {
        Some(Claims { team: None, .. }) => OwnSignature::NoTeam,
        Some(Claims { team: Some(_), .. }) => signer(&code)
            .map_or(OwnSignature::Unverifiable, |signer| {
                OwnSignature::Team(signer.team)
            }),
        None => OwnSignature::Unverifiable,
    }
}

/// Whether the other end of the socket `fd` was opened by the user this backend runs as.
pub(super) fn is_of_this_user(fd: RawFd) -> bool {
    let (mut user, mut group) = (libc::uid_t::MAX, libc::gid_t::MAX);
    // SAFETY: the call writes one id through each pointer, and both point to live locals of the
    // right type. A descriptor that is closed or no socket makes it return an error.
    let found = unsafe { libc::getpeereid(fd, &mut user, &mut group) } == 0;
    // SAFETY: geteuid takes nothing, touches no memory of ours and can't fail.
    found && user == unsafe { libc::geteuid() }
}

/// The verified signer of the process `token` names.
pub(super) fn signer_of(token: &AuditToken) -> Option<Signer> {
    signer(&running_code(token)?)
}

/// How many bytes wait to be read from the socket `fd`.
pub(super) fn unread(fd: RawFd) -> Option<usize> {
    let mut count: libc::c_int = 0;
    // SAFETY: this request writes one int, through a pointer to a live local of that type.
    let status = unsafe { libc::ioctl(fd, libc::FIONREAD, &mut count) };
    if status != 0 {
        return None;
    }
    usize::try_from(count).ok()
}

/// The code running in the process on the other end of the socket `fd`, not yet verified.
#[cfg(test)]
pub(super) fn peer_code(fd: RawFd) -> Option<SecCode> {
    running_code(&peer_token(fd).ok()?)
}

/// The process that last sent or read on the other end of the socket `fd`, or opened it. Once the
/// other end is closed the error is `NotConnected`.
pub(super) fn peer_token(fd: RawFd) -> std::io::Result<AuditToken> {
    let mut token = AuditToken::default();
    let mut written = size_of_val(&token) as libc::socklen_t;
    // SAFETY: the kernel writes at most `written` bytes, which is the size of `token`, and any bytes
    // make a valid array of integers. Both pointers are to locals that outlive the call.
    let status = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            (&raw mut token).cast(),
            &mut written,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if written as usize != size_of_val(&token) {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(token)
}

fn running_code(token: &AuditToken) -> Option<SecCode> {
    let bytes: Vec<u8> = token.iter().flat_map(|word| word.to_ne_bytes()).collect();
    let token = CFData::from_buffer(&bytes);
    let mut attributes = GuestAttributes::new();
    attributes.set_audit_token(token.as_concrete_TypeRef());
    SecCode::copy_guest_with_attribues(/*host*/ None, &attributes, Flags::NONE).ok()
}

/// Who signed `code`, if Apple issued the certificate and the code is still valid as it runs.
///
/// The names in a signature are only its maker's claims: anyone can sign a program that claims
/// JT's team. So they are put into a requirement, which holds only if the signature is intact, the
/// kernel still counts the process as valid, and the certificate itself belongs to the team.
fn signer(code: &SecCode) -> Option<Signer> {
    let Claims {
        team: Some(team),
        identifier: Some(identifier),
    } = claims(code)?
    else {
        return None;
    };
    // Both go into the requirement's text, so neither may hold anything that could end a string.
    let is_name = |name: &str, others: &[u8]| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || others.contains(&byte))
    };
    if !is_name(&team, b"") || !is_name(&identifier, b".-_") {
        return None;
    }
    let requirement = format!(
        "anchor apple generic and certificate leaf[subject.OU] = \"{team}\" and identifier \"{identifier}\""
    );
    meets(code, &requirement).ok()?;
    Some(Signer { team, identifier })
}

/// Validates the running `code`, on disk and in the kernel's view, and checks it against
/// `requirement`.
fn meets(code: &SecCode, requirement: &str) -> security_framework::base::Result<()> {
    let requirement: SecRequirement = requirement.parse()?;
    code.check_validity(Flags::NONE, &requirement)
}

/// What a signature says of itself, which proves nothing until it is verified.
#[derive(Debug, PartialEq, Eq)]
struct Claims {
    team: Option<String>,
    identifier: Option<String>,
}

fn claims(code: &SecCode) -> Option<Claims> {
    let mut information: CFDictionaryRef = std::ptr::null();
    // SAFETY: `code` is a live code object, which the function accepts in place of a static one. It
    // writes one pointer, to a local of that type.
    let status = unsafe {
        SecCodeCopySigningInformation(code.as_CFTypeRef(), SIGNING_INFORMATION, &mut information)
    };
    if status != 0 || information.is_null() {
        return None;
    }
    // SAFETY: the function succeeded, so this is a dictionary that the caller owns, with strings for
    // keys and CoreFoundation objects for values. The wrapper takes over that ownership and releases it.
    let information: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(information) };
    // SAFETY: both are constant strings that Security.framework keeps for the life of the process.
    // Each wrapper retains its string and releases only that.
    let (team, identifier) = unsafe {
        (
            CFString::wrap_under_get_rule(kSecCodeInfoTeamIdentifier),
            CFString::wrap_under_get_rule(kSecCodeInfoIdentifier),
        )
    };
    let text = |key: &CFString| {
        information
            .find(key)
            .and_then(|value| value.downcast::<CFString>())
            .map(|value| value.to_string())
    };
    Some(Claims {
        team: text(&team),
        identifier: text(&identifier),
    })
}

#[cfg(test)]
#[path = "peer_macos_tests.rs"]
mod tests;
