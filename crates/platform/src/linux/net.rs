//! Linux's answers about network paths for arke-core's `NetProbe`: which are on another
//! computer's storage (the kernel's mount table says: an NFS or SMB share, SFTP, a phone), and
//! whether a server answers (a TCP connection, as the C library resolves the name).

use std::cell::Cell;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use arke_core::net::{NetProbe, Reach};
use gio::prelude::*;
use url::Url;

use crate::linux::mounts;
use crate::types::NetConnect;

/// How long resolving the server's name may take before it counts as unreachable.
const RESOLVE_BUDGET: Duration = Duration::from_secs(3);
/// How long connecting to it may take.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

/// The original share name in an SMB mount at the root of the GVfs FUSE filesystem.
pub fn smb_mount_name(path: &Path) -> Option<String> {
    let parent = path.parent()?.file_name()?;
    if parent != "gvfs" && parent != ".gvfs" {
        return None;
    }
    let fields = path.file_name()?.to_str()?.strip_prefix("smb-share:")?;
    let name = fields
        .split(',')
        .find_map(|field| field.strip_prefix("share="))?;
    (!name.is_empty()).then(|| {
        percent_encoding::percent_decode_str(name)
            .decode_utf8_lossy()
            .into_owned()
    })
}

/// Convert SMB URLs and Windows UNC paths to a credential-free GIO URI.
pub fn smb_uri(input: &str) -> Option<Url> {
    let input = input.trim().trim_matches('"').trim();
    let uri = if input
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("smb://"))
    {
        Url::parse(input).ok()?
    } else {
        let path = input.replace('\\', "/");
        let (host, tail) = path.strip_prefix("//")?.split_once('/')?;
        if host.is_empty() || host.contains(['@', '?', '#', '%']) {
            return None;
        }
        let mut uri = Url::parse(&format!("smb://{host}/")).ok()?;
        uri.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(tail.split('/').filter(|part| !part.is_empty()));
        uri
    };
    (uri.host().is_some()
        && uri.username().is_empty()
        && uri.password().is_none()
        && uri.query().is_none()
        && uri.fragment().is_none()
        && uri
            .path_segments()?
            .next()
            .is_some_and(|share| !share.is_empty()))
    .then_some(uri)
}

/// Mount a share in the desktop session and return the path GVfs exposes to filesystem APIs.
pub fn connect_smb(request: &NetConnect) -> io::Result<PathBuf> {
    let mut uri = request
        .share
        .to_str()
        .and_then(smb_uri)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "Invalid SMB folder"))?;
    let credentials = request.credentials.clone();
    if let Some((user, password)) = &credentials {
        if user.contains('\0') || password.contains('\0') {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Invalid SMB credentials",
            ));
        }
        uri.set_username(user)
            .map_err(|()| io::Error::new(ErrorKind::InvalidInput, "Invalid SMB user name"))?;
    }
    let file = gio::File::for_uri(uri.as_str());
    let operation = gio::MountOperation::new();
    let prompted = Rc::new(Cell::new(false));
    let declined = Rc::new(Cell::new(false));
    operation.connect_ask_password({
        let prompted = Rc::clone(&prompted);
        let declined = Rc::clone(&declined);
        move |operation, _, _, domain, flags| {
            if !prompted.replace(true) {
                if let Some((user, password)) = &credentials {
                    operation.set_username(Some(user));
                    operation.set_domain(Some(domain));
                    operation.set_password(Some(password));
                    operation.set_password_save(gio::PasswordSave::Never);
                    operation.reply(gio::MountOperationResult::Handled);
                    return;
                }
                if flags.contains(gio::AskPasswordFlags::ANONYMOUS_SUPPORTED) {
                    operation.set_anonymous(true);
                    operation.reply(gio::MountOperationResult::Handled);
                    return;
                }
            }
            declined.set(true);
            operation.reply(gio::MountOperationResult::Aborted);
        }
    });
    let result = gio::glib::MainContext::new()
        .block_on(gio::glib::future_with_timeout(
            MOUNT_TIMEOUT,
            file.mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&operation)),
        ))
        .map_err(|_elapsed| {
            io::Error::new(
                ErrorKind::TimedOut,
                "Connecting to the shared folder timed out",
            )
        })?;
    if let Err(error) = result
        && !error.matches(gio::IOErrorEnum::AlreadyMounted)
    {
        let kind = if declined.get() || error.matches(gio::IOErrorEnum::PermissionDenied) {
            ErrorKind::PermissionDenied
        } else if error.matches(gio::IOErrorEnum::NotSupported) {
            ErrorKind::Unsupported
        } else {
            ErrorKind::Other
        };
        return Err(io::Error::new(kind, error));
    }
    let path = file
        .path()
        .ok_or_else(|| io::Error::other("GVfs mounted the share without a filesystem path"))?;
    if !std::fs::metadata(&path)?.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotADirectory,
            "The SMB location is not a folder",
        ));
    }
    Ok(path)
}

/// The probe.
pub struct LinuxNetProbe;

impl NetProbe for LinuxNetProbe {
    /// The path itself when it is on a network share ([`Mount::is_network`]); `None` elsewhere.
    /// No network access.
    fn unc(&self, path: &Path) -> Option<PathBuf> {
        let mounts = mounts::mounts()?;
        mounts::mount_of(&mounts, path)
            .filter(|mount| mount.is_network())
            .map(|_| path.to_path_buf())
    }

    fn reach(&self, server: &str) -> Reach {
        arke_core::net::tcp_reach(server, RESOLVE_BUDGET, CONNECT_TIMEOUT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smb_addresses_preserve_literal_unc_names_and_escaped_url_names() {
        for input in [
            r"\\nas\Team Files\résumé%",
            "smb://nas/Team%20Files/r%C3%A9sum%C3%A9%25",
        ] {
            assert_eq!(
                smb_uri(input).unwrap().as_str(),
                "smb://nas/Team%20Files/r%C3%A9sum%C3%A9%25"
            );
        }
        for input in [
            "nas",
            r"\\nas\",
            "smb://nas",
            "smb://nas//share",
            "smb://user@nas/share",
            "sftp://nas/share",
        ] {
            assert!(smb_uri(input).is_none(), "{input}");
        }
    }

    #[test]
    fn only_network_mounts_are_network_paths() {
        let probe = LinuxNetProbe;
        assert_eq!(probe.unc(Path::new("/")), None);
        assert_eq!(probe.unc(Path::new("/relative/nowhere")), None);
    }
}
