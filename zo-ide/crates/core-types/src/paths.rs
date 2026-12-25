//! Canonical resolution of zo's per-user state home (`~/.zo`).
//!
//! Single source of truth for the `ZO_CONFIG_HOME` → `ZO_HOME` →
//! `$HOME/.zo` chain, with a read-only legacy `$HOME/.forge` fallback
//! appended last. Before this module, the credential stores, the log path,
//! and the config tools each re-implemented the chain and drifted: all of
//! them silently ignored `ZO_HOME` (splitting user state away from the
//! configured home) and one read the variable UTF-8-only, dropping non-UTF-8
//! paths. `runtime::config` delegates here so every crate — including `api`,
//! which cannot depend on `runtime` — resolves the same directories.

use rand::Rng as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(windows)]
mod windows_owner_only {
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use std::path::{Component, Path, PathBuf};

    use cap_fs_ext::{
        FollowSymlinks, MetadataExt as _, OpenOptionsFollowExt as _,
        OpenOptionsMaybeDirExt as _,
    };
    use cap_std::fs::{Dir, File, OpenOptions, OpenOptionsExt as _};
    use cap_std::ambient_authority;
    use windows_permissions::constants::{
        AccessRights, AceFlags, AceType, SeObjectType, SecurityInformation,
    };
    use windows_permissions::{LocalBox, Sid, SecurityDescriptor};
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
        FILE_WRITE_DATA, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
    };

    use super::{classify_owner, private_open_intent, restrictable_directory, OwnerClass};

    const PRIVATE_DACL_PREFIX: &str = "D:P";

    fn invalid_path(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, message)
    }

    /// Split an absolute Windows path into its volume root and normal names.
    /// The volume root is the only ambient open; every caller-controlled name
    /// below it is opened relative to retained handles with no-follow.
    fn root_and_names(path: &Path) -> io::Result<(PathBuf, Vec<OsString>)> {
        let absolute = if path.is_absolute() {
            super::normalize_path_components(path)
        } else {
            super::normalize_path_components(&std::env::current_dir()?.join(path))
        };
        let mut root = PathBuf::new();
        let mut names = Vec::new();
        let mut saw_prefix = false;
        let mut saw_root = false;
        for component in absolute.components() {
            match component {
                Component::Prefix(prefix) if !saw_prefix && names.is_empty() => {
                    root.push(prefix.as_os_str());
                    saw_prefix = true;
                }
                Component::RootDir if saw_prefix && names.is_empty() => {
                    root.push(component.as_os_str());
                    saw_root = true;
                }
                Component::Normal(name) if saw_root => names.push(name.to_os_string()),
                Component::CurDir => {}
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
                | Component::Normal(_) => {
                    return Err(invalid_path(
                        "private Windows path must be absolute and stay on one volume",
                    ));
                }
            }
        }
        if !saw_prefix || !saw_root {
            return Err(invalid_path(
                "private Windows path must include a drive or UNC root",
            ));
        }
        Ok((root, names))
    }

    fn open_parent_no_follow(path: &Path) -> io::Result<(Dir, OsString)> {
        use cap_fs_ext::DirExt as _;

        let (root, mut names) = root_and_names(path)?;
        let leaf = names
            .pop()
            .ok_or_else(|| invalid_path("private path must name an entry below its volume"))?;
        let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
        for name in names {
            // `open_dir_nofollow` maps Windows symlinks and junctions to a
            // refusal instead of letting a reparse point redirect the walk.
            dir = dir.open_dir_nofollow(name)?;
        }
        Ok((dir, leaf))
    }

    fn entry_open_options(write: bool) -> OpenOptions {
        let data_access = if write { GENERIC_WRITE } else { GENERIC_READ };
        entry_options_with(data_access, write)
    }

    /// The options of an append. An explicit access mask replaces the append
    /// rights that `OpenOptions::append` would give, so the mask is the append-only
    /// part of a write: `FILE_GENERIC_WRITE` without `FILE_WRITE_DATA`, as std and
    /// cap-primitives use. Each write then goes to the end of the file.
    fn append_open_options() -> OpenOptions {
        entry_options_with(FILE_GENERIC_WRITE & !FILE_WRITE_DATA, true)
    }

    fn entry_options_with(data_access: u32, write: bool) -> OpenOptions {
        let mut options = OpenOptions::new();
        // A handle that may restrict an entry also asks for WRITE_OWNER, which
        // moves an entry created under the token's default owner to the user.
        let owner_access = if write { WRITE_OWNER } else { 0 };
        options
            .access_mode(
                data_access | READ_CONTROL | WRITE_DAC | owner_access | FILE_READ_ATTRIBUTES,
            )
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .follow(FollowSymlinks::No)
            .maybe_dir(true);
        options
    }

    pub(super) fn open_entry_no_follow(path: &Path, write: bool) -> io::Result<File> {
        let (parent, leaf) = open_parent_no_follow(path)?;
        let file = parent.open_with(leaf, &entry_open_options(write))?;
        let metadata = file.metadata()?;
        if metadata.is_symlink() {
            return Err(invalid_path(
                "private Windows path must not be a symlink or junction",
            ));
        }
        Ok(file)
    }

    pub(super) fn ensure_dir_no_follow(path: &Path) -> io::Result<()> {
        use cap_fs_ext::DirExt as _;

        let (root, names) = root_and_names(path)?;
        let Some((leaf, parents)) = names.split_last() else {
            return Err(invalid_path("refusing to modify a Windows volume root"));
        };
        let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
        for name in parents {
            dir = match dir.open_dir_nofollow(name) {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    match dir.create_dir(name) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                    // A concurrent junction plant loses this no-follow open;
                    // the walk never continues through the attacker's target.
                    dir.open_dir_nofollow(name)?
                }
                Err(error) => return Err(error),
            };
        }
        match dir.create_dir(leaf) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        // The leaf is reopened with the rights the policy needs: a read-only
        // handle cannot take a DACL. The open does not follow a reparse point,
        // so a junction planted at the leaf shows up in the metadata and is refused.
        let opened = dir.open_with(leaf, &entry_open_options(true))?;
        let metadata = opened.metadata()?;
        if !restrictable_directory(metadata.is_dir(), metadata.is_symlink()) {
            return Err(invalid_path(
                "secure Windows directory leaf is a symlink, junction, or non-directory",
            ));
        }
        let mut handle = opened.into_std();
        restrict_handle(&mut handle)
    }

    /// What the policy restricts: a directory's one entry inherits to whatever
    /// is inside it, a file's does not.
    #[derive(Clone, Copy)]
    enum EntryKind {
        Directory,
        File,
    }

    impl EntryKind {
        /// Read off a duplicate of the handle, which std can ask for metadata —
        /// the only road from a raw handle to "is this a directory" without
        /// `unsafe`.
        fn of<H: AsHandle>(handle: &H) -> io::Result<Self> {
            let twin = std::fs::File::from(handle.as_handle().try_clone_to_owned()?);
            Ok(if twin.metadata()?.is_dir() {
                Self::Directory
            } else {
                Self::File
            })
        }

        /// The inheritance a kind's one entry carries. A directory's entry is
        /// handed down to the entries already inside it and to the ones made
        /// later (t-43412): the system re-derives inherited entries the moment
        /// a container's DACL is set, so a protected DACL that hands nothing
        /// down leaves an existing child — a lock file's neighbour, the team
        /// inbox database — with no entry at all.
        fn ace_flags(self) -> AceFlags {
            match self {
                Self::Directory => AceFlags::ObjectInherit | AceFlags::ContainerInherit,
                Self::File => AceFlags::empty(),
            }
        }

        fn sddl_flags(self) -> &'static str {
            match self {
                Self::Directory => "OICI",
                Self::File => "",
            }
        }
    }

    fn owner_only_descriptor(kind: EntryKind) -> io::Result<LocalBox<SecurityDescriptor>> {
        let owner = windows_permissions::utilities::current_process_sid()?;
        let flags = kind.sddl_flags();
        format!("D:P(A;{flags};FA;;;{owner})").parse()
    }

    pub(super) fn restrict_handle<H: AsRawHandle + AsHandle>(handle: &mut H) -> io::Result<()> {
        // Already private: setting the DACL again only makes Windows re-derive
        // the inherited entries of everything inside a directory — a walk that
        // raced a sibling writer restricting its own fresh temp file under it
        // and undid that file's protected DACL (t-78118).
        if is_handle_owner_only(handle)? {
            return Ok(());
        }
        let current = windows_permissions::utilities::current_process_sid()?;
        let kind = EntryKind::of(handle)?;
        let owner = owner_class(handle, &current)?;
        if owner == OwnerClass::Other {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to change the DACL of a Windows entry owned by another SID",
            ));
        }
        let descriptor = owner_only_descriptor(kind)?;
        let dacl = descriptor
            .dacl()
            .ok_or_else(|| invalid_path("owner-only Windows descriptor has no DACL"))?;
        // An entry the token's default owner created moves to the token user in
        // the same call that applies the DACL. The owner check below accepts
        // only the token user, so the entry is left owned the way it is checked.
        let (security_info, new_owner) = if owner == OwnerClass::TokenDefault {
            (
                SecurityInformation::Owner
                    | SecurityInformation::Dacl
                    | SecurityInformation::ProtectedDacl,
                Some(current.as_ref()),
            )
        } else {
            (
                SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
                None,
            )
        };
        windows_permissions::wrappers::SetSecurityInfo(
            handle,
            SeObjectType::SE_FILE_OBJECT,
            security_info,
            new_owner,
            None,
            Some(dacl),
            None,
        )?;
        if is_handle_owner_only(handle)? {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Windows DACL did not remain owner-only after it was applied",
            ))
        }
    }

    pub(super) fn is_handle_owner_only<H: AsRawHandle + AsHandle>(handle: &H) -> io::Result<bool> {
        let current = windows_permissions::utilities::current_process_sid()?;
        let kind = EntryKind::of(handle)?;
        let descriptor = windows_permissions::wrappers::GetSecurityInfo(
            handle,
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Owner | SecurityInformation::Dacl,
        )?;
        if descriptor.owner() != Some(current.as_ref()) {
            return Ok(false);
        }
        let Some(dacl) = descriptor.dacl() else {
            // A null DACL grants everyone access, the opposite of owner-only.
            return Ok(false);
        };
        if dacl.len() != 1 {
            return Ok(false);
        }
        let Some(ace) = dacl.get_ace(0) else {
            return Ok(false);
        };
        if ace.ace_type() != AceType::ACCESS_ALLOWED_ACE_TYPE
            || ace.flags() != kind.ace_flags()
            || ace.mask() != AccessRights::FileAllAccess
            || ace.sid() != Some(current.as_ref())
        {
            return Ok(false);
        }
        let sddl = windows_permissions::wrappers::ConvertSecurityDescriptorToStringSecurityDescriptor(
            &descriptor,
            SecurityInformation::Dacl,
        )?;
        Ok(sddl.to_string_lossy().starts_with(PRIVATE_DACL_PREFIX))
    }

    pub(super) fn is_handle_current_user_owned<H: AsRawHandle>(handle: &H) -> io::Result<bool> {
        let current = windows_permissions::utilities::current_process_sid()?;
        Ok(owner_class(handle, &current)? != OwnerClass::Other)
    }

    /// Classify a retained handle's owner as the policy sees it. An entry with
    /// no owner SID is refused like one owned by another principal. The token's
    /// default owner is read only for an entry the token user does not own.
    fn owner_class<H: AsRawHandle>(handle: &H, current: &Sid) -> io::Result<OwnerClass> {
        let descriptor = windows_permissions::wrappers::GetSecurityInfo(
            handle,
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Owner,
        )?;
        let Some(owner) = descriptor.owner() else {
            return Ok(OwnerClass::Other);
        };
        let owner = owner.to_string();
        let current = current.to_string();
        if owner == current {
            return Ok(OwnerClass::CurrentUser);
        }
        let default_owner = token_default_owner()?;
        Ok(classify_owner(owner.as_str(), current.as_str(), default_owner))
    }

    /// The token's default owner as SID text: the owner Windows gives every entry
    /// this process creates without an explicit descriptor. The entry itself is
    /// not reachable without `unsafe`, so the owner is read from a probe entry.
    /// Only a successful read is kept, for the rest of the process.
    pub(super) fn token_default_owner() -> io::Result<&'static str> {
        static DEFAULT_OWNER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        if let Some(owner) = DEFAULT_OWNER.get() {
            return Ok(owner.as_str());
        }
        let owner = probe_default_owner()?;
        Ok(DEFAULT_OWNER.get_or_init(|| owner).as_str())
    }

    /// Create one entry under a fresh name and read the owner it was given. The
    /// probe is created only by this process. `create_new` refuses a name in
    /// use, and `FILE_FLAG_DELETE_ON_CLOSE` removes the entry when the handle
    /// closes, even if the process dies before the probe is dropped.
    fn probe_default_owner() -> io::Result<String> {
        use rand::Rng as _;
        use std::os::windows::fs::OpenOptionsExt as _;

        const PROBE_ATTEMPTS: usize = 8;
        for _ in 0..PROBE_ATTEMPTS {
            let name = format!(
                "zo-owner-probe-{}-{:032x}.tmp",
                std::process::id(),
                rand::rng().random::<u128>()
            );
            let probe = match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(DELETE | READ_CONTROL)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .open(std::env::temp_dir().join(name))
            {
                Ok(probe) => probe,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            let descriptor = windows_permissions::wrappers::GetSecurityInfo(
                &probe,
                SeObjectType::SE_FILE_OBJECT,
                SecurityInformation::Owner,
            )?;
            return descriptor
                .owner()
                .map(ToString::to_string)
                .ok_or_else(|| io::Error::other("the probe entry has no owner"));
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no unused name for the owner probe",
        ))
    }

    pub(super) fn restrict_path(path: &Path) -> io::Result<()> {
        let mut entry = open_entry_no_follow(path, true)?;
        restrict_handle(&mut entry)
    }

    pub(super) fn is_path_owner_only(path: &Path) -> io::Result<bool> {
        let entry = match open_entry_no_follow(path, false) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let metadata = entry.metadata()?;
        if metadata.is_file() && metadata.nlink() != 1 {
            return Ok(false);
        }
        is_handle_owner_only(&entry)
    }

    pub(super) fn open_private_file(
        path: &Path,
        append: bool,
        truncate: bool,
    ) -> io::Result<File> {
        let (parent, leaf) = open_parent_no_follow(path)?;
        let intent = private_open_intent(append, truncate);
        let mut options = if intent.data_write {
            entry_open_options(true)
        } else {
            append_open_options()
        };
        options
            .write(intent.write)
            .create(intent.create)
            .append(intent.append)
            .truncate(intent.truncate);
        let mut file = parent.open_with(leaf, &options)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.is_symlink() || metadata.nlink() != 1 {
            return Err(invalid_path(
                "private Windows target must be a singly linked regular file",
            ));
        }
        restrict_handle(&mut file)?;
        Ok(file)
    }

    pub(super) fn open_existing_private_file(path: &Path, append: bool) -> io::Result<File> {
        let (parent, leaf) = open_parent_no_follow(path)?;
        let mut options = if append {
            append_open_options()
        } else {
            entry_open_options(false)
        };
        options.read(!append).append(append);
        let file = parent.open_with(leaf, &options)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.is_symlink()
            || metadata.nlink() != 1
            || !is_handle_owner_only(&file)?
        {
            return Err(invalid_path(
                "private Windows target is not an owner-only singly linked regular file",
            ));
        }
        Ok(file)
    }

    pub(super) fn open_existing_private_file_read_write(path: &Path) -> io::Result<File> {
        let (parent, leaf) = open_parent_no_follow(path)?;
        let mut options = entry_open_options(true);
        options
            .access_mode(
                GENERIC_READ | GENERIC_WRITE | READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
            )
            .read(true)
            .write(true)
            // Lock and lease records are files that are unlinked or replaced
            // while this handle holds their lock. `maybe_dir` makes cap-std
            // drop `FILE_SHARE_DELETE`, and then every such unlink or rename
            // failed: an orphan session lock was never reclaimed and a stale
            // write lease never replaced (t-78118). The checks below still
            // refuse anything but an owner-only singly linked regular file.
            .maybe_dir(false);
        let file = parent.open_with(leaf, &options)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.is_symlink()
            || metadata.nlink() != 1
            || !is_handle_owner_only(&file)?
        {
            return Err(invalid_path(
                "private Windows target is not an owner-only singly linked regular file",
            ));
        }
        Ok(file)
    }

    pub(super) fn handle_matches_path(handle: &std::fs::File, path: &Path) -> io::Result<bool> {
        let named = open_entry_no_follow(path, false)?;
        let held_metadata = cap_std::fs::Metadata::from_file(handle)?;
        let named_metadata = named.metadata()?;
        Ok(
            named_metadata.is_file()
                && !named_metadata.is_symlink()
                && named_metadata.nlink() == 1
                && held_metadata.dev() == named_metadata.dev()
                && held_metadata.ino() == named_metadata.ino(),
        )
    }
}

/// Who owns an entry, as the owner-only policy sees it. Windows gives a new
/// entry the owner of the token that created it: the token's user for an
/// ordinary token, but the Administrators group for an elevated one.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerClass {
    /// The token's user SID (`TokenUser`).
    CurrentUser,
    /// The token's default owner (`TokenOwner`), which the token stamps on
    /// every entry it creates.
    TokenDefault,
    /// Any other principal. Its entries are refused, never restricted.
    Other,
}

/// Classify an entry's owner against the current token's user and default
/// owner. The comparison does not touch Windows, so the policy's decision can
/// be tested on every platform.
#[cfg(any(windows, test))]
fn classify_owner<T: PartialEq + ?Sized>(
    owner: &T,
    current_user: &T,
    token_default_owner: &T,
) -> OwnerClass {
    if owner == current_user {
        OwnerClass::CurrentUser
    } else if owner == token_default_owner {
        OwnerClass::TokenDefault
    } else {
        OwnerClass::Other
    }
}

/// What a private-file open asks the OS for, decided without touching Windows
/// so the rule can be tested everywhere. A create or a truncate needs write
/// intent: cap-primitives refuses one without it (`ERROR_INVALID_PARAMETER`).
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // each bool is one independent flag of the open, not a state machine
struct PrivateOpenIntent {
    write: bool,
    /// Whether the open takes the rights to overwrite data. An append takes only
    /// the append rights: with overwrite rights the position starts at 0 and the
    /// write replaces the file's first bytes instead of extending the file.
    data_write: bool,
    append: bool,
    create: bool,
    truncate: bool,
}

/// The open `open_private_file` makes: it always creates, truncates only when
/// it is not appending, and it writes.
#[cfg(any(windows, test))]
fn private_open_intent(append: bool, truncate: bool) -> PrivateOpenIntent {
    PrivateOpenIntent {
        write: true,
        data_write: !append,
        append,
        create: true,
        truncate: truncate && !append,
    }
}

/// Whether an opened directory may take the owner-only policy. A symlink or a
/// junction is refused even though its handle opens, because the policy would
/// then restrict the link itself. Platform-free so the rule is tested everywhere.
#[cfg(any(windows, test))]
fn restrictable_directory(is_dir: bool, is_link: bool) -> bool {
    is_dir && !is_link
}

/// Environment variable naming the highest-priority zo home.
pub const ZO_CONFIG_HOME_ENV: &str = "ZO_CONFIG_HOME";
/// Secondary home override honored after [`ZO_CONFIG_HOME_ENV`].
pub const ZO_HOME_ENV: &str = "ZO_HOME";
/// Directory name of the conventional per-user home under `$HOME`, and of
/// the per-project state directory under a workspace root.
pub const ZO_DIR_NAME: &str = ".zo";

const LEGACY_FORGE_DIR_NAME: &str = ".forge";

/// The person's home folder as zo reads it: `HOME`, and on Windows, which sets
/// no `HOME` unless a person does, the profile folder (`USERPROFILE`) — where
/// the window installs zo, zo's skills (`.zo/skills`) and the common skill
/// store (`.agents`) there (t-113689). With `HOME` alone zo found no home on
/// Windows, read none of those, and kept its sessions, logins and settings
/// in a new temporary folder each run.
#[must_use]
pub fn user_home() -> Option<PathBuf> {
    user_home_by(
        cfg!(windows),
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
    )
}

/// [`user_home`] by Windows' rule or by the others', with both variables
/// handed in, so both rules are tested wherever tests run. An empty variable
/// names no home.
#[must_use]
pub fn user_home_by(
    windows: bool,
    home: Option<std::ffi::OsString>,
    profile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let named = |value: Option<std::ffi::OsString>| {
        value.filter(|value| !value.is_empty()).map(PathBuf::from)
    };
    named(home).or_else(|| if windows { named(profile) } else { None })
}

/// All per-user global config homes, highest priority first: the canonical
/// `ZO_CONFIG_HOME` → `ZO_HOME` → `~/.zo` chain, de-duplicated. When the
/// person's home resolves ([`user_home`]), the read-only legacy `~/.forge`
/// fallback is appended last; no home contributes neither conventional home.
#[must_use]
pub fn zo_global_config_roots() -> Vec<PathBuf> {
    canonical_config_roots_from(
        std::env::var_os(ZO_CONFIG_HOME_ENV).map(PathBuf::from),
        std::env::var_os(ZO_HOME_ENV).map(PathBuf::from),
        user_home(),
    )
}

fn canonical_config_roots_from(
    config_home: Option<PathBuf>,
    zo_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Vec<PathBuf> {
    let user_home = user_home.filter(|home| !home.as_os_str().is_empty());
    dedupe_paths(
        config_home
            .into_iter()
            .chain(zo_home)
            .chain(user_home.iter().map(|home| home.join(ZO_DIR_NAME)))
            .chain(
                user_home
                    .iter()
                    .map(|home| home.join(LEGACY_FORGE_DIR_NAME)),
            ),
    )
}

fn dedupe_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for path in paths {
        if !path.as_os_str().is_empty() && !roots.iter().any(|existing| existing == &path) {
            roots.push(path);
        }
    }
    roots
}

/// The home THIS PERSON's sessions use — `~/.zo` — whatever this process was
/// told. `None` when no user home resolves.
///
/// Every other reader wants [`default_config_home`]: where THIS process reads
/// and writes, overrides and all. This one answers a different question, and
/// there is exactly one kind of caller for it — a guard asking "would this
/// write land in the person's own home?". Such a guard must not read the
/// override, because the override is the very test isolation it exists to
/// allow: asked through [`default_config_home`] it would answer "yes, the
/// person's home" for a test writing into its own temp directory, and refuse
/// the one write that was never a problem.
#[must_use]
pub fn conventional_config_home() -> Option<PathBuf> {
    user_home().map(|home| home.join(ZO_DIR_NAME))
}

/// The single canonical write location for user state (sessions,
/// credentials, generated settings): the first entry of
/// [`zo_global_config_roots`]. When no user home can be resolved, use one
/// process-scoped, unpredictably named, owner-only temporary Zo home rather
/// than leaking global state into the current working directory.
#[must_use]
pub fn default_config_home() -> PathBuf {
    zo_global_config_roots()
        .into_iter()
        .next()
        .unwrap_or_else(secure_unresolved_config_home)
}

static UNRESOLVED_CONFIG_HOME: OnceLock<PathBuf> = OnceLock::new();

fn secure_unresolved_config_home() -> PathBuf {
    UNRESOLVED_CONFIG_HOME
        .get_or_init(|| {
            create_secure_unresolved_config_home(&std::env::temp_dir())
                .unwrap_or_else(|_| persistence_disabled_home())
        })
        .clone()
}

fn create_secure_unresolved_config_home(temp_dir: &Path) -> std::io::Result<PathBuf> {
    let base = if temp_dir.is_absolute() {
        temp_dir.to_path_buf()
    } else {
        std::env::current_dir()?.join(temp_dir)
    }
    .canonicalize()?;

    for _ in 0..128 {
        let token = rand::rng().random::<u128>();
        let private_root = base.join(format!("zo-unresolved-home-{token:032x}"));
        match create_owner_only_dir(&private_root) {
            Ok(()) => {
                let home = private_root.join(ZO_DIR_NAME);
                if let Err(error) = create_owner_only_dir(&home) {
                    let _ = std::fs::remove_dir(&private_root);
                    return Err(error);
                }
                return Ok(home);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a private temporary Zo home",
    ))
}

fn create_owner_only_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)?;
    restrict_permissions_owner_only(path)
}

fn persistence_disabled_home() -> PathBuf {
    std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from(std::path::MAIN_SEPARATOR_STR))
        .join("zo-persistence-disabled")
        .join(ZO_DIR_NAME)
}

/// Environment variable that redirects all of zo's per-project `.zo/*`
/// operational state (todos, turn traces, …) out of the working directory. Set
/// it to a writable directory when the cwd is read-only or must stay clean
/// (a graded benchmark tree, a read-only mount). Unset → state lives under the
/// cwd as before. Distinct from the home chain above, which holds *global*
/// user state (credentials, sessions); this relocates *per-project* state.
pub const ZO_STATE_DIR_ENV: &str = "ZO_STATE_DIR";

/// Base directory under which a workspace's `.zo/` state is read and written:
/// the [`ZO_STATE_DIR_ENV`] override when set (and non-empty), else `cwd`.
/// Callers append `ZO_DIR_NAME`/… as before, so a single override relocates
/// every reader and writer consistently (no per-writer fallback drift).
#[must_use]
pub fn zo_state_base(cwd: &Path) -> PathBuf {
    state_base_from(std::env::var_os(ZO_STATE_DIR_ENV), cwd)
}

/// Env-free core of [`zo_state_base`], so the precedence is unit-testable
/// without mutating process state.
fn state_base_from(override_dir: Option<std::ffi::OsString>, cwd: &Path) -> PathBuf {
    match override_dir {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => cwd.to_path_buf(),
    }
}

/// Restrict a path to owner-only access (`0o700` for directories, `0o600` for
/// files) so other local users cannot read zo's prompts, transcripts, or
/// credentials.
///
/// This is the single source of truth for the permission policy that the
/// credential store, session persistence, and turn-trace writers all share.
/// Windows applies a protected DACL containing exactly one full-control ACE
/// for the current process SID; on a directory that ACE inherits to the
/// entries inside it, so what was already there keeps the user's access
/// (t-43412). The handle is opened without following any
/// symlink or junction component and the DACL is read back before success is
/// reported. Platforms where neither property can be established fail closed.
///
/// # Errors
/// Returns the underlying I/O error if the path exists but its permissions
/// cannot be changed.
pub fn restrict_permissions_owner_only(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};

        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if metadata.uid() != nix::unistd::geteuid().as_raw()
            || (!metadata.is_file() && !metadata.is_dir())
            || (metadata.is_file() && metadata.nlink() != 1)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "owner-only target is not a current-user-owned regular file or directory",
            ));
        }
        let mode = if metadata.is_dir() { 0o700 } else { 0o600 };
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        let after = file.metadata()?;
        if after.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "owner-only Unix mode did not remain restricted after chmod",
            ));
        }
    }
    #[cfg(windows)]
    {
        windows_owner_only::restrict_path(path)?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "owner-only filesystem permissions are unavailable on this platform",
        ));
    }
    Ok(())
}

/// Return whether `path` is a non-symlink entry owned by the current process
/// identity and inaccessible to other users. Regular files must also have a
/// single hard link. Any platform-specific property that cannot be verified is
/// treated as not private rather than silently trusted.
pub fn permissions_are_owner_only(path: &Path) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if metadata.file_type().is_symlink()
            || metadata.uid() != nix::unistd::geteuid().as_raw()
            || metadata.permissions().mode() & 0o077 != 0
            || (metadata.is_file() && metadata.nlink() != 1)
        {
            return Ok(false);
        }
        Ok(metadata.is_file() || metadata.is_dir())
    }
    #[cfg(windows)]
    {
        windows_owner_only::is_path_owner_only(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Apply the Windows owner-only DACL policy directly to an already retained
/// file or directory handle. This is used by capability-style callers so the
/// ACL update cannot be redirected by replacing a pathname after validation.
#[cfg(windows)]
pub fn restrict_windows_handle_owner_only<
    H: std::os::windows::io::AsRawHandle + std::os::windows::io::AsHandle,
>(
    handle: &mut H,
) -> std::io::Result<()> {
    windows_owner_only::restrict_handle(handle)
}

/// Verify the Windows owner-only DACL policy on an already retained handle.
/// `Ok(false)` is the fail-closed result for an owner mismatch, inherited or
/// additional ACE, unprotected DACL, or non-full-control owner ACE. A
/// directory's one ACE must inherit to what is inside it and a file's must
/// not, so a directory restricted the old, non-inheriting way reads `Ok(false)`
/// until it is restricted again (t-43412).
#[cfg(windows)]
pub fn windows_handle_is_owner_only<
    H: std::os::windows::io::AsRawHandle + std::os::windows::io::AsHandle,
>(
    handle: &H,
) -> std::io::Result<bool> {
    windows_owner_only::is_handle_owner_only(handle)
}

/// Verify that an already retained Windows file or directory handle is owned
/// by the current token's user or by its default owner (the Administrators
/// group for an elevated token), the two owners the policy can restrict. Any
/// other owner is refused. This is separate from DACL privacy so callers can
/// classify an owner-owned but overly broad entry before tightening it.
#[cfg(windows)]
pub fn windows_handle_is_current_user_owned<H: std::os::windows::io::AsRawHandle>(
    handle: &H,
) -> std::io::Result<bool> {
    windows_owner_only::is_handle_current_user_owned(handle)
}

/// Open an existing owner-only Windows regular file without following any
/// symlink or junction component. `append` selects append-only versus read-only
/// data access; both paths validate the protected current-SID DACL and one-link
/// identity on the retained handle. An append-only handle cannot be locked:
/// `LockFileEx` needs read or write data access and fails with
/// `ERROR_ACCESS_DENIED`, so a lock file opens with
/// [`open_windows_owner_only_regular_file_read_write`].
#[cfg(windows)]
pub fn open_windows_owner_only_regular_file(
    path: &Path,
    append: bool,
) -> std::io::Result<std::fs::File> {
    windows_owner_only::open_existing_private_file(path, append)
        .map(cap_std::fs::File::into_std)
}

/// Open an existing owner-only Windows regular file for read/write access
/// without following reparse points. Used by lease records that are locked,
/// inspected, and sometimes atomically replaced under the same handle proof.
#[cfg(windows)]
pub fn open_windows_owner_only_regular_file_read_write(
    path: &Path,
) -> std::io::Result<std::fs::File> {
    windows_owner_only::open_existing_private_file_read_write(path)
        .map(cap_std::fs::File::into_std)
}

/// Create a Windows directory chain without following symlinks or junctions
/// and apply the protected current-SID DACL to the leaf directory.
#[cfg(windows)]
pub fn ensure_windows_owner_only_dir_no_follow(path: &Path) -> std::io::Result<()> {
    windows_owner_only::ensure_dir_no_follow(path)
}

/// Compare a retained Windows file handle with a pathname opened no-follow.
/// This closes the unlink/recreate race for advisory lock files.
#[cfg(windows)]
pub fn windows_file_handle_matches_path(
    file: &std::fs::File,
    path: &Path,
) -> std::io::Result<bool> {
    windows_owner_only::handle_matches_path(file, path)
}

/// Symlink-safe, owner-only (`0o600`) write of secret bytes (OAuth refresh
/// tokens, client secrets, ADC credentials) to `path`.
///
/// This writes in place: the permission bits are set at file creation, but the
/// write itself is a plain truncating overwrite — there is no atomic
/// temp-file-plus-rename and no `fsync` durability barrier, so a crash mid-write
/// can leave a truncated file. That is acceptable for these credentials (they
/// are re-fetched on the next run); do not describe it as atomic.
///
/// This is the single source of truth for the "write a private credential file"
/// policy so callers do not each re-derive the symlink/permission handling and
/// drift:
/// - the parent directory is created if missing and restricted to owner-only;
/// - a pre-existing target must be a regular file (never a symlink or special
///   file), so a planted symlink cannot redirect the write to an attacker's
///   target;
/// - on Unix the file is created with mode `0o600` *at creation* and opened
///   with `O_NOFOLLOW | O_NONBLOCK`, closing the TOCTOU window between the
///   pre-check and the open (a symlink is refused, and a swapped FIFO/device
///   cannot block the open); the opened fd is then re-checked to be a regular
///   file, and permissions are re-restricted for the case where the file
///   already existed.
///
/// On non-Unix platforms the symlink/regular-file pre-check still applies and
/// the bytes are written; POSIX permission bits do not exist there.
///
/// # Errors
/// Returns an I/O error if the parent cannot be prepared, the existing target
/// is not a regular file, a symlink is encountered on open, or the write fails.
pub fn write_secret_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    write_private_file(path, contents, &ParentDirPolicy::CreateAndRestrict)
}

/// How [`write_private_file`] treats `path`'s parent directory before writing.
pub enum ParentDirPolicy {
    /// Create the parent (and its ancestors) if missing and restrict it to
    /// owner-only. Correct for a credential file whose whole directory chain the
    /// caller owns (OAuth/ADC under the config home).
    CreateAndRestrict,
    /// Leave the parent directory entirely alone: the caller has already created
    /// and permissioned the leaf directory, and its ancestors may be shared,
    /// pre-existing directories this process does not own (chmod-ing those would
    /// `EPERM`). Used by the prompt cache, whose `ensure_private_dir` restricts
    /// the leaf dirs separately.
    LeaveParent,
}

/// The shared symlink-safe, owner-only (`0o600`) file write behind
/// [`write_secret_file`], parameterized by how the parent directory is handled
/// so the credential writers and the prompt cache reuse one implementation of
/// the symlink-rejection + `O_NOFOLLOW`/`0o600` policy rather than duplicating
/// it. Writes in place (no atomic rename / `fsync`), exactly as
/// [`write_secret_file`] documents.
///
/// # Errors
/// Returns an I/O error if the parent cannot be prepared (when requested), the
/// existing target is not a regular file, a symlink is encountered on open, or
/// the write fails.
pub fn write_private_file(
    path: &Path,
    contents: &[u8],
    parent_policy: &ParentDirPolicy,
) -> std::io::Result<()> {
    if matches!(parent_policy, ParentDirPolicy::CreateAndRestrict) {
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            #[cfg(not(windows))]
            std::fs::create_dir_all(parent)?;
            #[cfg(windows)]
            windows_owner_only::ensure_dir_no_follow(parent)?;
            restrict_permissions_owner_only(parent)?;
        }
    }

    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            restrict_permissions_owner_only(path)?;
        }
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("private file path is not a regular file: {}", path.display()),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    #[cfg(windows)]
    {
        let mut file = windows_owner_only::open_private_file(path, false, true)?;
        std::io::Write::write_all(&mut file, contents)
    }

    #[cfg(not(windows))]
    let mut options = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // `O_NOFOLLOW` rejects a symlink at `path`; `O_NONBLOCK` ensures the
        // open of a swapped FIFO/device returns instead of blocking on it.
        options.mode(0o600);
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    #[cfg(not(windows))]
    let mut file = options.open(path)?;
    // Re-check the *opened* fd, not the earlier `symlink_metadata`: a FIFO or
    // device swapped in between the pre-check and the open would pass the
    // `is_file` check yet not be a regular file, so reject anything the open
    // actually landed on that is not one.
    #[cfg(not(windows))]
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("private file path is not a regular file: {}", path.display()),
        ));
    }
    #[cfg(not(windows))]
    {
        restrict_permissions_owner_only(path)?;
        std::io::Write::write_all(&mut file, contents)
    }
}

/// Append `contents` to a private file under the same symlink-rejection +
/// `O_NOFOLLOW`/`0o600` policy as [`write_private_file`], creating the file
/// owner-only when absent. Appends in place (`O_APPEND`), no fsync — for
/// best-effort ledger/journal lines whose loss on a crash is acceptable but
/// whose write must never follow a planted symlink, land on a swapped
/// FIFO/device, or leave umask-widened permissions behind.
///
/// # Errors
/// Returns an I/O error if the existing target is not a regular file, a
/// symlink is encountered on open, or the write fails.
pub fn append_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            restrict_permissions_owner_only(path)?;
        }
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("private file path is not a regular file: {}", path.display()),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    #[cfg(windows)]
    {
        let mut file = windows_owner_only::open_private_file(path, true, false)?;
        std::io::Write::write_all(&mut file, contents)
    }

    #[cfg(not(windows))]
    let mut options = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // Same rationale as `write_private_file`: `O_NOFOLLOW` rejects a
        // symlink at `path` (closing the pre-check/open TOCTOU window) and
        // `O_NONBLOCK` keeps a swapped FIFO/device from blocking the open;
        // `mode(0o600)` makes the CREATED file owner-only at birth instead of
        // umask-wide-then-chmod.
        options.mode(0o600);
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    #[cfg(not(windows))]
    let mut file = options.open(path)?;
    #[cfg(not(windows))]
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("private file path is not a regular file: {}", path.display()),
        ));
    }
    #[cfg(not(windows))]
    std::io::Write::write_all(&mut file, contents)
}

/// Read an owner-only, singly linked regular file without following the leaf
/// symlink (or any Windows junction/symlink component). This is the read-side
/// counterpart of [`write_private_file`] for credentials and trust stores.
/// Files whose ownership or private access cannot be proven are rejected.
pub fn read_private_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;

    let mut file = open_private_file_for_read(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// `len` bytes at `offset` of the file [`read_private_file`] would read, under
/// the same checks — for a reader that remembers where a record sits instead
/// of holding the record.
pub fn read_private_file_range(path: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    use std::io::{Read as _, Seek as _};

    let mut file = open_private_file_for_read(path)?;
    file.seek(std::io::SeekFrom::Start(offset))?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn open_private_file_for_read(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt as _;

        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)?
    };
    #[cfg(windows)]
    let file = open_windows_owner_only_regular_file(path, false)?;
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "private file reads are unavailable on this platform",
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != nix::unistd::geteuid().as_raw()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.nlink() != 1
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "private file is not an owner-only singly linked regular file",
            ));
        }
    }
    Ok(file)
}

/// Lexically normalize a path: drop `.` (current-dir) components and resolve
/// each `..` (parent-dir) by popping the previous component. Performs no
/// filesystem access, so it is purely syntactic.
///
/// This is the single source of truth for the `..`-traversal collapsing that
/// both the config path resolver and the workspace-trust gate rely on; two
/// independent copies of this logic are exactly the divergence risk that
/// matters for trust and path decisions.
#[must_use]
pub fn normalize_path_components(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Resolve `path` to the exact location `fs::write` will touch, so that a check
/// of the path sees the true destination.
///
/// `fs::write` follows a symlink at the leaf to its target and resolves every
/// symlink and `..` in the parent directories through the OS. So we follow a leaf
/// symlink, one that leads to nothing yet as well, and `canonicalize` the deepest
/// existing ancestor — which resolves intermediate symlinked directories and `..`
/// segments soundly (lexical `..` collapsing is UNSOUND across a symlink: `ws/d/..`
/// is `/` when `ws/d -> /outside`, not `ws`) — and re-append the missing tail (the
/// file being created).
///
/// Until neither changes the path. One pass is not enough: a `..` that takes back
/// a folder that is not there, or a file, leaves a path no pass has looked at, and
/// `ws/new/../link` is `ws/link`, which may lead out of the workspace.
#[must_use]
pub fn resolve_for_boundary_check(path: &Path) -> PathBuf {
    // Twice the links a system follows to open one file, and some.
    const MOST_PASSES: usize = 128;
    let mut current = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for _ in 0..MOST_PASSES {
        let next = match current.read_link() {
            // A relative target starts from the link's own folder.
            Ok(target) => current.parent().unwrap_or_else(|| Path::new("")).join(target),
            Err(_) => normalize_path_components(&resolve_existing_ancestor(&current)),
        };
        // As text: two paths that differ by a `/.` or a slash at the end are equal.
        if next.as_os_str() == current.as_os_str() {
            return next;
        }
        current = next;
    }
    // Links in a circle, or more of them than any system follows: it opens nothing
    // by this path either.
    path.to_path_buf()
}

/// Canonicalize the deepest existing ancestor of `path` (resolving symlinks and
/// `..` in the existing prefix the way the OS does), then re-append the missing
/// tail. `symlink_metadata` (lstat) marks the boundary between the existing prefix
/// and the not-yet-created tail so a dangling leaf is not mistaken for a plain
/// missing component.
fn resolve_existing_ancestor(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    while current.symlink_metadata().is_err() {
        match current.file_name() {
            Some(name) => {
                suffix.push(name.to_owned());
                if !current.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    if current.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    // `canonicalize` resolves intermediate symlinked dirs and `..` soundly; on an
    // unresolvable prefix (e.g. a symlink cycle → `ELOOP`) fall back to the lstat'd
    // prefix, which stays put rather than inventing an out-of-tree path.
    let mut resolved = current.canonicalize().unwrap_or(current);
    for name in suffix.into_iter().rev() {
        resolved.push(name);
    }
    resolved
}

/// The longest plain Windows path, in characters, before the terminating NUL
/// (`MAX_PATH` is 260 with it). A longer one reaches its file only verbatim.
const PLAIN_PATH_MOST: usize = 259;

/// The names Windows reads as a device in a plain path, whatever extension
/// follows them: `C:\work\con.txt` is the console, `\\?\C:\work\con.txt` a file.
const DOS_DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
    "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// `path` in the spelling git and a person read: on Windows a verbatim drive
/// path (`\\?\C:\…`, what `canonicalize` answers) without its prefix, when
/// that names the same file ([`plain_drive_spelling`]); any other path as it
/// is. Git for Windows cannot make a folder under a verbatim path —
/// `git worktree add \\?\C:\…` stops at `could not create leading directories
/// of '//?/C:/…'` — and a cwd set to one is read back verbatim, so every
/// relative path joined onto it is verbatim too.
#[must_use]
pub fn without_verbatim_prefix(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(plain) = path.to_str().and_then(plain_drive_spelling) {
        return std::borrow::Cow::Owned(PathBuf::from(plain));
    }
    std::borrow::Cow::Borrowed(path)
}

/// `\\?\C:\…` as `C:\…`, only when Windows reads the plain spelling as the
/// same file: a drive path (a `\\?\UNC\…` share or a device keeps its
/// prefix), at most 259 characters (`MAX_PATH` less its NUL), with no empty
/// name, no `.` or `..`, no `/`, no name ending in a dot or a space and no DOS
/// device name — each of which a plain path reads as something else. A rule on the text
/// alone, so it holds the same on every platform it is tested on.
#[must_use]
pub fn plain_drive_spelling(text: &str) -> Option<&str> {
    let plain = text.strip_prefix(r"\\?\")?;
    let (drive, rest) = plain.split_at_checked(2)?;
    let mut letters = drive.chars();
    if !(letters.next()?.is_ascii_alphabetic() && letters.next() == Some(':')) {
        return None;
    }
    let names = rest.strip_prefix('\\')?;
    if plain.chars().count() > PLAIN_PATH_MOST {
        return None;
    }
    let names = names.strip_suffix('\\').unwrap_or(names);
    if names.is_empty() {
        return Some(plain);
    }
    let reads_the_same = |name: &str| {
        let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.contains('/')
            && !name.ends_with(['.', ' '])
            && !DOS_DEVICE_NAMES.iter().any(|device| stem.eq_ignore_ascii_case(device))
    };
    names.split('\\').all(reads_the_same).then_some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Windows sets no `HOME`, and the window puts zo, its skills and the
    /// common store under the profile folder there: zo's home is that folder,
    /// not a new temporary one each run (t-113689). A `HOME` a person set
    /// still comes first, as zo has always read it, and nothing changes
    /// elsewhere.
    #[test]
    fn a_windows_user_home_without_home_is_the_profile_folder() {
        use std::ffi::OsString;
        let profile = || Some(OsString::from(r"C:\Users\person"));
        assert_eq!(
            user_home_by(true, None, profile()),
            Some(PathBuf::from(r"C:\Users\person"))
        );
        assert_eq!(
            user_home_by(true, Some(OsString::new()), profile()),
            Some(PathBuf::from(r"C:\Users\person"))
        );
        assert_eq!(
            user_home_by(true, Some(OsString::from(r"D:\home")), profile()),
            Some(PathBuf::from(r"D:\home"))
        );
        assert_eq!(user_home_by(false, None, profile()), None);
        assert_eq!(
            user_home_by(false, Some(OsString::from("/Users/person")), None),
            Some(PathBuf::from("/Users/person"))
        );
    }

    /// A verbatim drive path is read without its prefix — what git and the
    /// person read — and the same text comes back where nothing changes.
    #[test]
    fn a_verbatim_drive_path_reads_as_its_plain_spelling() {
        assert_eq!(plain_drive_spelling(r"\\?\C:\Users\dev\repo\created"), Some(r"C:\Users\dev\repo\created"));
        assert_eq!(plain_drive_spelling(r"\\?\d:\work\"), Some(r"d:\work\"));
        assert_eq!(plain_drive_spelling(r"\\?\C:\"), Some(r"C:\"));
        assert_eq!(plain_drive_spelling(r"C:\Users\dev\repo"), None, "already plain");
        assert_eq!(plain_drive_spelling("/home/dev/repo"), None);
    }

    /// Where the plain spelling would name another file, the prefix stays.
    #[test]
    fn a_verbatim_path_whose_plain_spelling_reads_otherwise_keeps_its_prefix() {
        for kept in [
            r"\\?\UNC\server\share\repo",
            r"\\?\Volume{0c8a1b2c-0000-0000-0000-100000000000}\repo",
            r"\\?\C:",
            r"\\?\C:repo",
            r"\\?\C:\Users\dev\..\repo",
            r"\\?\C:\Users\dev\.\repo",
            r"\\?\C:\Users\dev\\repo",
            r"\\?\C:\Users\dev\a/b",
            r"\\?\C:\Users\dev\trailing.",
            r"\\?\C:\Users\dev\trailing ",
            r"\\?\C:\Users\dev\con",
            r"\\?\C:\Users\dev\Nul.txt",
            r"\\?\C:\Users\dev\lpt9 .log",
        ] {
            assert_eq!(plain_drive_spelling(kept), None, "{kept}");
        }
        let long = format!(r"\\?\C:\{}", "segment\\".repeat(40));
        assert_eq!(plain_drive_spelling(&long), None, "past MAX_PATH");
        assert_eq!(plain_drive_spelling(r"\\?\C:\Users\dev\console"), Some(r"C:\Users\dev\console"));
    }

    /// The spelling is changed on Windows alone: elsewhere `\\?\` is a name.
    #[test]
    fn only_windows_reads_a_verbatim_prefix() {
        let verbatim = Path::new(r"\\?\C:\Users\dev\repo");
        let read = without_verbatim_prefix(verbatim);
        if cfg!(windows) {
            assert_eq!(read.as_ref(), Path::new(r"C:\Users\dev\repo"));
        } else {
            assert_eq!(read.as_ref(), verbatim);
        }
    }

    #[test]
    fn restrictable_directories_are_plain_directories_only() {
        assert!(restrictable_directory(true, false));
        assert!(!restrictable_directory(true, true), "a junction must be refused");
        assert!(!restrictable_directory(false, false), "a file is not a directory");
    }

    #[test]
    fn an_append_open_does_not_take_overwrite_rights() {
        assert!(
            !private_open_intent(true, false).data_write,
            "an append with overwrite rights writes from offset 0"
        );
        assert!(private_open_intent(false, true).data_write);
    }

    /// Windows only. Two appends to one private file keep both rows in order. The
    /// flag in the message says whether the probed default owner is the token user.
    #[cfg(windows)]
    #[test]
    fn two_private_appends_keep_both_rows_in_order() {
        use rand::Rng as _;

        let root = std::env::temp_dir().join(format!(
            "zo-append-rows-{}-{:032x}",
            std::process::id(),
            rand::rng().random::<u128>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("rows.jsonl");
        append_private_file(&path, b"first\n").unwrap();
        append_private_file(&path, b"second\n").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let token_user = windows_permissions::utilities::current_process_sid()
            .unwrap()
            .to_string();
        let default_is_user = windows_owner_only::token_default_owner().unwrap() == token_user;
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(text, "first\nsecond\n", "default_owner_is_user={default_is_user}");
    }

    #[test]
    fn private_creating_opens_ask_for_write_intent() {
        for (append, truncate) in [(false, true), (false, false), (true, true), (true, false)] {
            let intent = private_open_intent(append, truncate);
            assert_eq!(intent.append, append, "{intent:?}");
            assert!(intent.create, "{intent:?}");
            assert!(
                intent.write,
                "a create without write intent is refused on Windows: {intent:?}"
            );
        }
        assert!(!private_open_intent(true, true).truncate, "an append never truncates");
    }

    #[test]
    fn owner_classes_accept_the_token_user_and_the_token_default_owner_only() {
        // An ordinary token's default owner is its own user.
        assert_eq!(classify_owner(&"user", &"user", &"user"), OwnerClass::CurrentUser);
        // An elevated token stamps Administrators, its default owner, on the
        // entries it creates, while its user stays the account. Those are ours.
        assert_eq!(
            classify_owner(&"administrators", &"user", &"administrators"),
            OwnerClass::TokenDefault
        );
        // Any other principal's entry is refused.
        assert_eq!(
            classify_owner(&"other", &"user", &"administrators"),
            OwnerClass::Other
        );
        // An ordinary token meeting an Administrators-owned entry has no
        // default-owner match, so that entry is refused too.
        assert_eq!(
            classify_owner(&"administrators", &"user", &"user"),
            OwnerClass::Other
        );
    }

    /// Windows only. An entry this process creates is restricted to the token
    /// user, whichever owner Windows gave it. The flag in the message says whether
    /// the probed default owner is the token user, so a failure shows which case ran.
    #[cfg(windows)]
    #[test]
    fn a_restricted_entry_ends_owned_by_the_token_user() {
        use rand::Rng as _;

        let root = std::env::temp_dir().join(format!(
            "zo-owner-normalize-{}-{:032x}",
            std::process::id(),
            rand::rng().random::<u128>()
        ));
        let entry = root.join("entry");
        std::fs::create_dir_all(&entry).unwrap();
        restrict_permissions_owner_only(&entry).unwrap();
        let token_user = windows_permissions::utilities::current_process_sid()
            .unwrap()
            .to_string();
        let default_is_user = windows_owner_only::token_default_owner().unwrap() == token_user;
        let owner_only = permissions_are_owner_only(&entry).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(owner_only, "default_owner_is_user={default_is_user}");
    }

    /// Windows only (t-43412). A folder the policy restricts may already hold
    /// entries that reach it only by inheritance — the session store's
    /// `team_inbox/team_inbox.sqlite3`, a lock file's neighbour. Restricting
    /// the folder must leave the user in those entries: `SetSecurityInfo`
    /// gives a container's existing children the inheritable entries of the
    /// new DACL and takes back the ones they inherited before, so a protected
    /// DACL whose one entry does not inherit leaves them with no entry at all
    /// and their next open is refused. Main's Windows CI never got this far
    /// (its read-only handle took no DACL); PR #4's did, and the `team_inbox`
    /// test read 「injected」 where it expected 「failed」.
    #[cfg(windows)]
    #[test]
    fn restricting_a_folder_keeps_the_user_in_the_entries_already_inside_it() {
        use rand::Rng as _;

        let root = std::env::temp_dir().join(format!(
            "zo-owner-inherit-{}-{:032x}",
            std::process::id(),
            rand::rng().random::<u128>()
        ));
        let store = root.join("store");
        let nested = store.join("team_inbox");
        std::fs::create_dir_all(&nested).unwrap();
        let inner = nested.join("team_inbox.sqlite3");
        std::fs::write(&inner, b"rows").unwrap();
        let neighbour = store.join("session.jsonl");
        std::fs::write(&neighbour, b"{}").unwrap();

        ensure_windows_owner_only_dir_no_follow(&store).unwrap();

        let store_owner_only = permissions_are_owner_only(&store);
        let inner_reopened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&inner)
            .map(drop);
        let neighbour_read = std::fs::read(&neighbour);
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            matches!(store_owner_only, Ok(true)),
            "the restricted folder is not owner-only: {store_owner_only:?}"
        );
        assert!(
            inner_reopened.is_ok(),
            "a plain file two levels inside the restricted folder lost the user's access: {inner_reopened:?}"
        );
        assert_eq!(
            neighbour_read.as_deref().ok(),
            Some(&b"{}"[..]),
            "a plain neighbour of the lock file lost the user's access: {neighbour_read:?}"
        );
    }

    #[test]
    fn normalize_collapses_dot_and_parent_components() {
        assert_eq!(
            normalize_path_components(Path::new("/a/./b/../c")),
            PathBuf::from("/a/c")
        );
        assert_eq!(
            normalize_path_components(Path::new("a/b/../../d")),
            PathBuf::from("d")
        );
    }

    #[test]
    fn canonical_roots_skip_empty_home_before_appending_zo() {
        assert_eq!(
            canonical_config_roots_from(
                Some(PathBuf::from("/config")),
                Some(PathBuf::new()),
                Some(PathBuf::new()),
            ),
            vec![PathBuf::from("/config")]
        );
        assert!(canonical_config_roots_from(
            Some(PathBuf::new()),
            Some(PathBuf::new()),
            Some(PathBuf::new()),
        )
        .is_empty());
    }

    #[test]
    fn global_roots_append_legacy_forge_last_without_changing_primary() {
        let _guard = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prior = [
            (ZO_CONFIG_HOME_ENV, std::env::var_os(ZO_CONFIG_HOME_ENV)),
            (ZO_HOME_ENV, std::env::var_os(ZO_HOME_ENV)),
            ("HOME", std::env::var_os("HOME")),
            // Windows' fallback home (`user_home`): cleared too, so the
            // no-home case below is one on Windows as well.
            ("USERPROFILE", std::env::var_os("USERPROFILE")),
        ];
        std::env::remove_var(ZO_CONFIG_HOME_ENV);
        std::env::remove_var(ZO_HOME_ENV);
        std::env::remove_var("USERPROFILE");
        let home = std::env::temp_dir().join(format!(
            "zo-global-roots-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::env::set_var("HOME", &home);

        let roots = zo_global_config_roots();
        assert_eq!(
            roots,
            vec![home.join(ZO_DIR_NAME), home.join(LEGACY_FORGE_DIR_NAME)]
        );
        assert_eq!(roots.first(), Some(&home.join(ZO_DIR_NAME)));
        assert_eq!(default_config_home(), home.join(ZO_DIR_NAME));

        std::env::remove_var("HOME");
        assert!(zo_global_config_roots().is_empty());

        for (key, value) in prior {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }

    #[test]
    fn no_home_fallback_is_private_absolute_and_process_stable() {
        let _guard = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prior = [
            (ZO_CONFIG_HOME_ENV, std::env::var_os(ZO_CONFIG_HOME_ENV)),
            (ZO_HOME_ENV, std::env::var_os(ZO_HOME_ENV)),
            ("HOME", std::env::var_os("HOME")),
            // Windows' fallback home (`user_home`), or Windows has a home here.
            ("USERPROFILE", std::env::var_os("USERPROFILE")),
        ];
        for (key, _) in &prior {
            std::env::remove_var(key);
        }

        let first = default_config_home();
        let second = default_config_home();

        for (key, value) in prior {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }

        assert!(first.is_absolute());
        assert_eq!(first, second);
        assert_eq!(first.file_name(), Some(std::ffi::OsStr::new(ZO_DIR_NAME)));
        assert!(first.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&first)
                    .expect("temporary Zo home metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(first.parent().expect("private parent"))
                    .expect("private parent metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn state_base_prefers_non_empty_override_else_cwd() {
        let cwd = Path::new("/work/proj");
        assert_eq!(
            state_base_from(Some("/state".into()), cwd),
            PathBuf::from("/state")
        );
        assert_eq!(state_base_from(None, cwd), PathBuf::from("/work/proj"));
        // An empty override must not silently send state to the filesystem root.
        assert_eq!(
            state_base_from(Some("".into()), cwd),
            PathBuf::from("/work/proj")
        );
    }

    // A FIFO swapped in at the target passes the `symlink_metadata` pre-check
    // yet is not a regular file; the post-open re-check must reject it (and
    // `O_NONBLOCK` keeps the open from blocking on the FIFO).
    #[cfg(unix)]
    #[test]
    fn write_private_file_rejects_a_fifo_target() {
        let dir = std::env::temp_dir().join(format!(
            "zo-fifo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("target");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).expect("mkfifo");

        // A pre-existing FIFO is caught by the `symlink_metadata` pre-check
        // (`AlreadyExists`, "not a regular file"). The post-open `is_file`
        // re-check plus `O_NONBLOCK` are the defense for the harder case — a FIFO
        // swapped in *after* the pre-check — which cannot be raced
        // deterministically here; either layer rejects, and the call never
        // blocks or writes through the FIFO.
        let error = write_private_file(&path, b"secret", &ParentDirPolicy::LeaveParent)
            .expect_err("a FIFO target must be rejected");
        assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::InvalidInput
            ) || error.raw_os_error().is_some(),
            "unexpected error kind for FIFO rejection: {error:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every path of up to three steps over a workspace with links that lead out of
    /// it, against the system itself: what it opens by the path is what the resolver
    /// names, and what the resolver names has no link left on its way.
    #[test]
    #[cfg(unix)]
    fn a_path_is_resolved_to_the_file_the_system_opens() {
        const STEPS: [&str; 12] = ["..", ".", "", "new", "file", "dir", "out", "to-file", "to-new", "loop", "by-dir", "by-new"];
        let base = std::env::temp_dir().join(format!("zo-resolved-paths-{}", std::process::id()));
        std::fs::create_dir_all(base.join("ws/dir")).expect("workspace dir");
        std::fs::create_dir_all(base.join("outside/dir")).expect("outside dir");
        let base = base.canonicalize().expect("real path");
        let workspace = base.join("ws");
        for file in ["ws/file", "ws/dir/file", "outside/file"] {
            std::fs::write(base.join(file), "x").expect("file");
        }
        for (link, to) in [
            ("out", "../outside"),
            ("to-file", "../outside/file"),
            ("to-new", "../outside/new"),
            ("loop", "loop"),
            ("by-dir", "dir/../to-file"),
            ("by-new", "new/../to-new"),
        ] {
            std::os::unix::fs::symlink(to, workspace.join(link)).expect("link");
        }

        let mut paths = vec![workspace.clone()];
        let mut from = 0;
        for _ in 0..3 {
            let longer: Vec<_> = paths[from..].iter().flat_map(|path| STEPS.map(|step| path.join(step))).collect();
            from = paths.len();
            paths.extend(longer);
        }
        for path in paths {
            let resolved = resolve_for_boundary_check(&path);
            if let Ok(opened) = path.canonicalize() {
                assert_eq!(resolved, opened, "{}", path.display());
            }
            let there = resolved.ancestors().find(|place| place.symlink_metadata().is_ok()).expect("a folder that is there");
            match there.canonicalize() {
                Ok(real) => assert_eq!(real, there, "a link is left in {} for {}", resolved.display(), path.display()),
                Err(_) => assert!(
                    std::fs::OpenOptions::new().append(true).create(true).open(&resolved).is_err(),
                    "{} is written through a link for {}",
                    resolved.display(),
                    path.display()
                ),
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
