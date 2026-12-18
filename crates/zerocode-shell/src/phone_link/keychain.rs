//! Preflight automatic phone-link starts only. Login Keychain checks a
//! partition as well as the application's designated requirement. A local
//! signature has no Developer ID team, so a different build usually needs
//! interactive approval. Never request password data to find this out.
//!
//! A match is only a reason to try the normal, OS-authorized read. It is
//! not authorization. Unknown metadata waits for an explicit start.

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType as _};
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::propertylist;
use core_foundation::string::CFString;
use std::ptr::{null, null_mut};

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecCodeCopySelf(flags: u32, code: *mut CFTypeRef) -> i32;
    fn SecCodeCopySigningInformation(code: CFTypeRef, flags: u32, info: *mut CFTypeRef) -> i32;
    static kSecCodeInfoTeamIdentifier: CFTypeRef;
    static kSecCodeInfoUnique: CFTypeRef;
    fn SecKeychainCopyDomainDefault(domain: u32, keychain: *mut CFTypeRef) -> i32;
    fn SecKeychainGetStatus(keychain: CFTypeRef, status: *mut u32) -> i32;
    fn SecKeychainFindGenericPassword(
        keychain: CFTypeRef,
        service_len: u32,
        service: *const u8,
        account_len: u32,
        account: *const u8,
        password_len: *mut u32,
        password: *mut *mut std::ffi::c_void,
        item: *mut CFTypeRef,
    ) -> i32;
    fn SecKeychainItemCopyAccess(item: CFTypeRef, access: *mut CFTypeRef) -> i32;
    static kSecACLAuthorizationPartitionID: CFTypeRef;
    fn SecAccessCopyMatchingACLList(access: CFTypeRef, tag: CFTypeRef) -> CFTypeRef;
    fn SecACLCopyContents(
        acl: CFTypeRef,
        apps: *mut CFTypeRef,
        description: *mut CFTypeRef,
        selector: *mut u16,
    ) -> i32;
}

/// # Safety
/// A non-null `value` must be a retained object returned by a Copy function.
unsafe fn owned(value: CFTypeRef) -> Option<CFType> {
    // SAFETY: the caller transfers the Copy retain to the wrapper.
    (!value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
}

fn field(dict: &CFDictionary, key: CFTypeRef) -> Option<CFType> {
    let value = *dict.find(key)?;
    // SAFETY: both signing information and property lists contain CF objects.
    Some(unsafe { CFType::wrap_under_get_rule(value) })
}

fn partition() -> Option<String> {
    let mut code = null();
    let mut info = null();
    // SAFETY: live output slots; both Copy calls return retained objects.
    // kSecCSSigningInformation (1 << 1) includes the team if present.
    unsafe {
        if SecCodeCopySelf(0, &raw mut code) != 0 {
            return None;
        }
        let code = owned(code)?;
        if SecCodeCopySigningInformation(code.as_CFTypeRef(), 1 << 1, &raw mut info) != 0 {
            return None;
        }
        let info = owned(info)?.downcast_into::<CFDictionary>()?;
        if let Some(team) = field(&info, kSecCodeInfoTeamIdentifier) {
            let team = team.downcast_into::<CFString>()?.to_string();
            return (!team.is_empty()).then(|| format!("teamid:{team}"));
        }
        let hash = field(&info, kSecCodeInfoUnique)?.downcast_into::<CFData>()?;
        (hash.bytes().len() == 20).then(|| format!("cdhash:{}", hex(hash.bytes())))
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The legacy partition ACL description is a hex-encoded plist. Its format
/// is not guaranteed by the SDK; never infer approval from a partial match.
fn listed(description: &str, expected: &str) -> Option<bool> {
    if description.len() > 64 * 1024 || !description.len().is_multiple_of(2) {
        return None;
    }
    let bytes = description
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let (plist, _) = propertylist::create_with_data(CFData::from_buffer(&bytes), 0).ok()?;
    // SAFETY: CFPropertyListCreateWithData returned a retained property list.
    let dict = unsafe { owned(plist)? }.downcast_into::<CFDictionary>()?;
    let partitions =
        field(&dict, CFString::new("Partitions").as_CFTypeRef())?.downcast_into::<CFArray>()?;
    Some(partitions.iter().any(|item| {
        // SAFETY: the array is from a property list and retains its elements.
        unsafe { CFType::wrap_under_get_rule(*item) }
            .downcast_into::<CFString>()
            .is_some_and(|entry| entry.to_string() == expected)
    }))
}

fn item_partitions(keychain: &CFType, account: &str) -> Option<String> {
    let service = super::CREDENTIAL_SERVICE;
    let mut item = null();
    let mut access = null();
    let mut apps = null();
    let mut description = null();
    let mut selector = 0;
    // SAFETY: lengths match live strings, the password outputs are NULL,
    // and each Copy/Find result stays alive until its last use.
    unsafe {
        if SecKeychainFindGenericPassword(
            keychain.as_CFTypeRef(),
            service.len() as u32,
            service.as_ptr(),
            account.len().try_into().ok()?,
            account.as_ptr(),
            null_mut(),
            null_mut(),
            &raw mut item,
        ) != 0
        {
            return None;
        }
        let item = owned(item)?;
        if SecKeychainItemCopyAccess(item.as_CFTypeRef(), &raw mut access) != 0 {
            return None;
        }
        let access = owned(access)?;
        let acls = owned(SecAccessCopyMatchingACLList(
            access.as_CFTypeRef(),
            kSecACLAuthorizationPartitionID,
        ))?
        .downcast_into::<CFArray>()?;
        if acls.len() != 1
            || SecACLCopyContents(
                *acls.get(0)?,
                &raw mut apps,
                &raw mut description,
                &raw mut selector,
            ) != 0
        {
            return None;
        }
        drop(owned(apps));
        Some(owned(description)?.downcast_into::<CFString>()?.to_string())
    }
}

pub(super) fn may_resume(accounts: &[&str]) -> bool {
    let Some(expected) = partition() else {
        return false;
    };
    let mut keychain = null();
    let mut status = 0;
    // SAFETY: domain 0 is kSecPreferencesDomainUser, the same domain the
    // provider uses; the retained keychain lives through all item lookups.
    let keychain = unsafe {
        if SecKeychainCopyDomainDefault(0, &raw mut keychain) != 0 {
            return false;
        }
        let Some(keychain) = owned(keychain) else {
            return false;
        };
        if SecKeychainGetStatus(keychain.as_CFTypeRef(), &raw mut status) != 0 || status & 1 == 0 {
            return false;
        }
        keychain
    };
    accounts.iter().all(|account| {
        item_partitions(&keychain, account).and_then(|acl| listed(&acl, &expected)) == Some(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_build_or_team_partition_allows_an_automatic_attempt() {
        let acl = hex(br#"<plist version="1.0"><dict><key>Partitions</key><array>
            <string>cdhash:1234</string><string>teamid:EXAMPLE</string>
            </array></dict></plist>"#);
        assert_eq!(listed(&acl, "cdhash:1234"), Some(true));
        assert_eq!(listed(&acl, "cdhash:123"), Some(false));
        assert_eq!(listed(&acl, "cdhash:4321"), Some(false));
        assert_eq!(listed(&acl, "teamid:EXAMPLE"), Some(true));
        assert_eq!(listed(&acl, "teamid:OTHER"), Some(false));
        for unknown in ["", "0", "zz", "deadbeef"] {
            assert_eq!(listed(unknown, "cdhash:1234"), None);
        }
    }
}
