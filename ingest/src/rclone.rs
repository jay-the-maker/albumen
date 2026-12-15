// SPDX-License-Identifier: Apache-2.0

//! rclone transport for SMB, SFTP, WebDAV, and Backblaze B2.
//!
//! Albumen does not vendor rclone. The binary is a separate process. Each
//! `put_verified` uploads through rclone, reads the object back, and checks
//! SHA-256. SMB, SFTP, WebDAV, and B2 do not keep nanosecond mtimes, so the
//! exact source mtime and digest are stored in a sibling
//! `.{name}.albumen-verify` object and restored on read. That sibling is
//! transport metadata, not a camera sidecar. An existing object is not
//! overwritten. A mounted SMB share is a filesystem directory:
//! [`crate::local::LocalStore`] copies that path.

use crate::dest;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::checksum::sha256_hex;
use crate::discover::{check_filename, file_name_str};
use crate::error::IngestError;
use crate::export::scratch_name_chars;
use crate::local::finalize_verified;
use crate::mtime::{from_unix_nanos_string, mtime_of, set_mtime, to_unix_nanos_string};
use crate::store::{BlobStore, VerifiedObject};

const VERIFY_SUFFIX: &str = ".albumen-verify";

/// A remote reached by shelling out to rclone.
pub struct RcloneStore {
    bin: PathBuf,
    /// Remote path of the directory, with a trailing slash. `:sftp:`,
    /// `:smb:share/`, or `:b2:bucket/prefix/`.
    root: String,
    flags: Vec<String>,
    secrets: Vec<String>,
    label: String,
    /// Host and port this store contacts. Logged once, before the first rclone run.
    contact: Option<(String, u16)>,
    contact_logged: AtomicBool,
}

impl std::fmt::Debug for RcloneStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RcloneStore")
            .field("root", &self.root)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

impl RcloneStore {
    pub fn sftp(
        bin: impl Into<PathBuf>,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
    ) -> Result<Self, IngestError> {
        let bin = bin.into();
        let obscured = obscure(&bin, password)?;
        Ok(Self {
            flags: vec![
                "--sftp-host".into(),
                host.into(),
                "--sftp-port".into(),
                port.to_string(),
                "--sftp-user".into(),
                user.into(),
                "--sftp-pass".into(),
                obscured.clone(),
                "--sftp-known-hosts-file".into(),
                "none".into(),
            ],
            secrets: vec![obscured, password.to_string()],
            root: ":sftp:".into(),
            label: format!("sftp://{user}@{host}:{port}"),
            bin,
            contact: Some((host.to_string(), port)),
            contact_logged: AtomicBool::new(false),
        })
    }

    pub fn webdav(
        bin: impl Into<PathBuf>,
        url: &str,
        user: &str,
        password: &str,
    ) -> Result<Self, IngestError> {
        let bin = bin.into();
        let obscured = obscure(&bin, password)?;
        let (host, port) = crate::ledger::endpoint_host_port(url)?;
        Ok(Self {
            flags: vec![
                "--webdav-url".into(),
                url.trim_end_matches('/').into(),
                "--webdav-user".into(),
                user.into(),
                "--webdav-pass".into(),
                obscured.clone(),
            ],
            secrets: vec![obscured, password.to_string()],
            root: ":webdav:".into(),
            label: format!("webdav://{url}"),
            bin,
            contact: Some((host, port)),
            contact_logged: AtomicBool::new(false),
        })
    }

    /// An SMB share through rclone's `smb` backend.
    ///
    /// `share` is the share name on `host`. `domain` is the SMB domain, or
    /// empty when the server does not use one. Port 445 is the usual port.
    /// A share that is already mounted on this computer is a directory:
    /// [`crate::local::LocalStore`] copies that path. This constructor is the
    /// path for a share rclone dials itself. The copy is add-only. An object
    /// that is already stored stays, and removing the source leaves that
    /// object in place.
    pub fn smb(
        bin: impl Into<PathBuf>,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
        share: &str,
        domain: &str,
    ) -> Result<Self, IngestError> {
        check_smb_host(host)?;
        if port == 0 {
            return Err(IngestError::store(
                "smb",
                host,
                "SMB port must be between 1 and 65535",
            ));
        }
        check_smb_user(user)?;
        check_share(share)?;
        if !domain.is_empty() {
            check_smb_domain(domain)?;
        }
        let bin = bin.into();
        let obscured = obscure(&bin, password)?;
        let mut flags = vec![
            "--smb-host".into(),
            host.into(),
            "--smb-port".into(),
            port.to_string(),
            "--smb-user".into(),
            user.into(),
            "--smb-pass".into(),
            obscured.clone(),
        ];
        if !domain.is_empty() {
            flags.push("--smb-domain".into());
            flags.push(domain.into());
        }
        Ok(Self {
            flags,
            secrets: vec![obscured, password.to_string()],
            root: format!(":smb:{share}/"),
            label: format!("smb://{user}@{host}:{port}/{share}"),
            bin,
            contact: Some((host.to_string(), port)),
            contact_logged: AtomicBool::new(false),
        })
    }

    /// Append a relative prefix under this remote. The prefix comes from the
    /// destination URL. Credentials stay out of `label`.
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        let prefix = prefix.trim_matches('/');
        if prefix.is_empty() {
            return self;
        }
        self.root = format!("{}{prefix}/", self.root);
        let label = self.label.trim_end_matches('/');
        self.label = format!("{label}/{prefix}");
        self
    }

    /// Copy `source` to `relative`, which may contain `/`.
    ///
    /// The stored name is the last component of `relative`. A suffix chosen
    /// for a collision can differ from the source basename. An existing
    /// object is left in place. The bytes are read back and checked.
    pub fn put_relative(
        &self,
        source: &Path,
        relative: &str,
    ) -> Result<VerifiedObject, IngestError> {
        crate::export::check_relative(relative)?;
        if !source.is_file() {
            return Err(IngestError::NotAFile(source.to_path_buf()));
        }
        let base = relative.rsplit('/').next().unwrap_or(relative);
        check_filename(base)?;
        if self.remote_exists(relative)? {
            return Err(IngestError::AlreadyExists {
                filename: relative.to_string(),
                destination: format!("{}{relative}", self.label),
            });
        }
        let digest = sha256_hex(source)?;
        let mtime = mtime_of(source)?;
        let nanos = to_unix_nanos_string(mtime);
        let data = self.remote(relative);
        let verify_rel = verify_relative(relative);
        let verify = self.remote(&verify_rel);
        if let Err(err) = self.copy_to(path_arg(source)?, &data, base) {
            let _ = self.delete_remote(&data, base);
            return Err(err);
        }
        let record = format!("{nanos}\n{digest}\n");
        if let Err(err) = self.write_text(&verify, &record, base) {
            let _ = self.delete_remote(&data, base);
            let _ = self.delete_remote(&verify, base);
            return Err(err);
        }
        let read_back = match self.cat(&verify, base) {
            Ok(text) => text,
            Err(err) => {
                let _ = self.delete_remote(&data, base);
                let _ = self.delete_remote(&verify, base);
                return Err(err);
            }
        };
        if read_back != record {
            let _ = self.delete_remote(&data, base);
            let _ = self.delete_remote(&verify, base);
            return Err(IngestError::store(
                "verify record",
                base,
                "the mtime record read back did not match what was written",
            ));
        }
        let downloaded = temp_path(base);
        let guard = TempPath {
            path: downloaded.clone(),
            armed: true,
        };
        if let Err(err) = self.copy_to(&data, path_arg(&downloaded)?, base) {
            let _ = self.delete_remote(&data, base);
            let _ = self.delete_remote(&verify, base);
            return Err(err);
        }
        let actual_digest = match sha256_hex(&downloaded) {
            Ok(hash) => hash,
            Err(err) => {
                let _ = self.delete_remote(&data, base);
                let _ = self.delete_remote(&verify, base);
                return Err(err);
            }
        };
        drop(guard);
        if actual_digest != digest {
            let removed = self.delete_remote(&data, base).is_ok()
                && self.delete_remote(&verify, base).is_ok();
            return Err(IngestError::checksum_mismatch(
                base,
                digest,
                actual_digest,
                data,
                removed,
            ));
        }
        let byte_len = fs::metadata(source)
            .map_err(|err| IngestError::io(source, err))?
            .len();
        Ok(VerifiedObject {
            filename: relative.to_string(),
            sha256: digest,
            byte_len,
            mtime,
            sha256_verify_ms: 0,
        })
    }

    pub fn exists_relative(&self, relative: &str) -> Result<bool, IngestError> {
        self.remote_exists(relative)
    }

    fn remote_exists(&self, relative: &str) -> Result<bool, IngestError> {
        let output = self.run(&["lsf".into(), self.remote(relative)])?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_missing(&stderr) {
                return Ok(false);
            }
            return Err(self.fail("lsf", relative, &output));
        }
        Ok(!String::from_utf8_lossy(&output.stdout)
            .lines()
            .all(|line| line.trim().is_empty()))
    }

    /// Backblaze B2 through rclone's `b2` backend.
    pub fn b2(
        bin: impl Into<PathBuf>,
        account: &str,
        key: &str,
        bucket: &str,
        prefix: &str,
    ) -> Result<Self, IngestError> {
        check_bucket(bucket)?;
        Ok(Self {
            flags: vec![
                "--b2-account".into(),
                account.into(),
                "--b2-key".into(),
                key.into(),
            ],
            secrets: vec![account.to_string(), key.to_string()],
            root: format!(":b2:{}/{}", bucket, normalize_prefix(prefix)),
            label: format!("b2://{bucket}/{prefix}"),
            bin: bin.into(),
            contact: Some(("api.backblazeb2.com".to_string(), 443)),
            contact_logged: AtomicBool::new(false),
        })
    }

    /// S3-compatible endpoint through rclone. CI uses this against MinIO as
    /// the stand-in for B2, which has no local server.
    pub fn s3(
        bin: impl Into<PathBuf>,
        endpoint: &str,
        bucket: &str,
        access_key: &str,
        secret_key: &str,
        prefix: &str,
    ) -> Result<Self, IngestError> {
        check_bucket(bucket)?;
        let (host, port) = crate::ledger::endpoint_host_port(endpoint)?;
        let store = Self {
            flags: vec![
                "--s3-provider".into(),
                "Minio".into(),
                "--s3-endpoint".into(),
                endpoint.trim_end_matches('/').into(),
                "--s3-access-key-id".into(),
                access_key.into(),
                "--s3-secret-access-key".into(),
                secret_key.into(),
                "--s3-force-path-style".into(),
            ],
            secrets: vec![access_key.to_string(), secret_key.to_string()],
            root: format!(":s3:{}/{}", bucket, normalize_prefix(prefix)),
            label: format!("s3://{bucket}/{prefix}"),
            bin: bin.into(),
            contact: Some((host, port)),
            contact_logged: AtomicBool::new(false),
        };
        store.ensure_s3_bucket(bucket)?;
        Ok(store)
    }

    fn ensure_s3_bucket(&self, bucket: &str) -> Result<(), IngestError> {
        let output = self.run(&["mkdir".into(), format!(":s3:{bucket}")])?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("BucketAlready") || stderr.to_ascii_lowercase().contains("already") {
            return Ok(());
        }
        Err(self.fail("mkdir", bucket, &output))
    }

    fn remote(&self, name: &str) -> String {
        format!("{}{name}", self.root)
    }

    fn verify_name(filename: &str) -> String {
        format!(".{filename}{VERIFY_SUFFIX}")
    }

    fn exists(&self, name: &str) -> Result<bool, IngestError> {
        let output = self.run(&[
            "lsf".into(),
            self.root.clone(),
            "--files-only".into(),
            "--max-depth".into(),
            "1".into(),
        ])?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_missing(&stderr) {
                return Ok(false);
            }
            return Err(self.fail("lsf", name, &output));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout.lines().any(|line| line.trim() == name))
    }

    fn put_new(&self, source: &Path, filename: &str) -> Result<VerifiedObject, IngestError> {
        let actual = file_name_str(source)?;
        if actual != filename {
            return Err(IngestError::FilenameMismatch {
                source_name: actual,
                requested: filename.to_string(),
            });
        }
        if self.exists(filename)? {
            return Err(IngestError::AlreadyExists {
                filename: filename.to_string(),
                destination: format!("{}{filename}", self.label),
            });
        }
        let source_str = path_arg(source)?;
        let digest = sha256_hex(source)?;
        let mtime = mtime_of(source)?;
        let nanos = to_unix_nanos_string(mtime);
        let data = self.remote(filename);
        let verify = self.remote(&Self::verify_name(filename));
        if let Err(err) = self.copy_to(source_str, &data, filename) {
            let _ = self.delete_name(filename);
            return Err(err);
        }
        let record = format!("{nanos}\n{digest}\n");
        if let Err(err) = self.write_text(&verify, &record, filename) {
            let _ = self.delete_name(filename);
            return Err(err);
        }
        let read_back = match self.cat(&verify, filename) {
            Ok(text) => text,
            Err(err) => {
                let _ = self.delete_name(filename);
                return Err(err);
            }
        };
        if read_back != record {
            let _ = self.delete_name(filename);
            return Err(IngestError::store(
                "verify record",
                filename,
                "the mtime record read back did not match what was written",
            ));
        }
        let downloaded = temp_path(filename);
        let guard = TempPath {
            path: downloaded.clone(),
            armed: true,
        };
        if let Err(err) = self.copy_to(&data, path_arg(&downloaded)?, filename) {
            let _ = self.delete_name(filename);
            return Err(err);
        }
        let actual_digest = match sha256_hex(&downloaded) {
            Ok(hash) => hash,
            Err(err) => {
                let _ = self.delete_name(filename);
                return Err(err);
            }
        };
        if actual_digest != digest {
            let removed = self.delete_name(filename).is_ok();
            return Err(IngestError::checksum_mismatch(
                filename,
                digest,
                actual_digest,
                data,
                removed,
            ));
        }
        drop(guard);
        let byte_len = fs::metadata(source)
            .map_err(|err| IngestError::io(source, err))?
            .len();
        Ok(VerifiedObject {
            filename: filename.to_string(),
            sha256: digest,
            byte_len,
            mtime,
            sha256_verify_ms: 0,
        })
    }

    fn copy_to(&self, source: &str, dest: &str, filename: &str) -> Result<(), IngestError> {
        let output = self.run(&["copyto".into(), source.into(), dest.into()])?;
        if output.status.success() {
            return Ok(());
        }
        Err(self.fail("copyto", filename, &output))
    }

    fn write_text(&self, remote: &str, text: &str, filename: &str) -> Result<(), IngestError> {
        let path = temp_path(filename);
        let guard = TempPath {
            path: path.clone(),
            armed: true,
        };
        let mut file = dest::create_file(&path)?;
        file.write_all(text.as_bytes())
            .map_err(|err| IngestError::io(&path, err))?;
        file.sync_all().map_err(|err| IngestError::io(&path, err))?;
        drop(file);
        self.copy_to(path_arg(&path)?, remote, filename)?;
        drop(guard);
        Ok(())
    }

    fn cat(&self, remote: &str, filename: &str) -> Result<String, IngestError> {
        let output = self.run(&["cat".into(), remote.into()])?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        Err(self.fail("cat", filename, &output))
    }

    fn delete_name(&self, filename: &str) -> Result<(), IngestError> {
        self.delete_remote(&self.remote(filename), filename)?;
        self.delete_remote(&self.remote(&Self::verify_name(filename)), filename)?;
        Ok(())
    }

    fn delete_remote(&self, remote: &str, filename: &str) -> Result<(), IngestError> {
        let output = self.run(&["deletefile".into(), remote.into()])?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_missing(&stderr) {
            return Ok(());
        }
        Err(self.fail("deletefile", filename, &output))
    }

    fn note_contact(&self) -> Result<(), IngestError> {
        let Some((host, port)) = &self.contact else {
            return Ok(());
        };
        if self.contact_logged.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        if let Err(err) = crate::ledger::record_anchored_connection("connect", host, *port) {
            self.contact_logged.store(false, Ordering::Relaxed);
            return Err(err);
        }
        Ok(())
    }

    fn run(&self, args: &[String]) -> Result<Output, IngestError> {
        self.note_contact()?;
        let mut command = Command::new(&self.bin);
        command
            .arg("--config")
            .arg(empty_rclone_config()?)
            .arg("--log-level")
            .arg("ERROR")
            .arg("--retries")
            .arg("1")
            .arg("--low-level-retries")
            .arg("1");
        command.args(args);
        command.args(&self.flags);
        command
            .output()
            .map_err(|err| IngestError::store("rclone", &self.label, err))
    }

    fn fail(&self, operation: &'static str, filename: &str, output: &Output) -> IngestError {
        let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        for secret in &self.secrets {
            if !secret.is_empty() {
                stderr = stderr.replace(secret, "***");
            }
        }
        let code = output
            .status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "signal".into());
        IngestError::store(
            operation,
            filename,
            format!("rclone exited {code}: {}", stderr.trim()),
        )
    }
}

impl BlobStore for RcloneStore {
    fn put_verified(&self, source: &Path, filename: &str) -> Result<VerifiedObject, IngestError> {
        check_filename(filename)?;
        if !source.is_file() {
            return Err(IngestError::NotAFile(source.to_path_buf()));
        }
        self.put_new(source, filename)
    }

    fn get_verified(&self, filename: &str, dest_dir: &Path) -> Result<VerifiedObject, IngestError> {
        check_filename(filename)?;
        dest::create_dir_all(dest_dir)?;
        let dest = dest_dir.join(filename);
        if dest.exists() {
            return Err(IngestError::AlreadyExists {
                filename: filename.to_string(),
                destination: dest.display().to_string(),
            });
        }
        let data = self.remote(filename);
        if let Err(err) = self.copy_to(&data, path_arg(&dest)?, filename) {
            let _ = dest::remove_file(&dest);
            return Err(err);
        }
        let record = match self.cat(&self.remote(&Self::verify_name(filename)), filename) {
            Ok(text) => text,
            Err(err) => {
                let _ = dest::remove_file(&dest);
                return Err(err);
            }
        };
        let (nanos, expected) = match parse_verify(&record) {
            Ok(parsed) => parsed,
            Err(err) => {
                let _ = dest::remove_file(&dest);
                return Err(IngestError::store("verify record", filename, err));
            }
        };
        let mtime = match from_unix_nanos_string(&nanos, filename) {
            Ok(mtime) => mtime,
            Err(err) => {
                let _ = dest::remove_file(&dest);
                return Err(err);
            }
        };
        if let Err(err) = set_mtime(&dest, mtime) {
            let _ = dest::remove_file(&dest);
            return Err(err);
        }
        let expected_bytes = match parse_hex32(&expected) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = dest::remove_file(&dest);
                return Err(IngestError::store("verify record", filename, err));
            }
        };
        finalize_verified(&dest, filename, &expected_bytes, mtime)
    }

    fn delete(&self, filename: &str) -> Result<(), IngestError> {
        check_filename(filename)?;
        self.delete_name(filename)
    }
}

fn obscure(bin: &Path, password: &str) -> Result<String, IngestError> {
    let output = Command::new(bin)
        .arg("--config")
        .arg(empty_rclone_config()?)
        .arg("obscure")
        .arg(password)
        .output()
        .map_err(|err| IngestError::store("rclone obscure", "password", err))?;
    if !output.status.success() {
        return Err(IngestError::store(
            "rclone obscure",
            "password",
            String::from_utf8_lossy(&output.stderr).trim(),
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return Err(IngestError::store(
            "rclone obscure",
            "password",
            "rclone obscure returned an empty password",
        ));
    }
    Ok(text)
}

fn parse_verify(text: &str) -> Result<(String, String), String> {
    let mut lines = text.lines();
    let nanos = lines
        .next()
        .filter(|line| !line.is_empty())
        .ok_or_else(|| "mtime record is empty".to_string())?;
    let digest = lines
        .next()
        .filter(|line| line.len() == 64 && line.chars().all(|ch| ch.is_ascii_hexdigit()))
        .ok_or_else(|| "mtime record is missing a sha256".to_string())?;
    if lines.next().is_some() {
        return Err("mtime record has extra lines".to_string());
    }
    Ok((nanos.to_string(), digest.to_string()))
}

fn parse_hex32(value: &str) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|_| format!("invalid sha256 {value}"))?;
    }
    Ok(out)
}

fn verify_relative(relative: &str) -> String {
    match relative.rsplit_once('/') {
        Some((parent, name)) => format!("{parent}/.{name}{VERIFY_SUFFIX}"),
        None => format!(".{relative}{VERIFY_SUFFIX}"),
    }
}

fn is_missing(stderr: &str) -> bool {
    let text = stderr.to_ascii_lowercase();
    text.contains("not found")
        || text.contains("doesn't exist")
        || text.contains("does not exist")
        || text.contains("404")
}

fn check_smb_host(host: &str) -> Result<(), IngestError> {
    let bad = host.is_empty()
        || host.contains('/')
        || host.contains('\\')
        || host.contains('\0')
        || host.chars().any(|ch| ch.is_whitespace() || ch.is_control());
    if bad {
        return Err(IngestError::store(
            "smb",
            host,
            "SMB host must be a host name or address",
        ));
    }
    Ok(())
}

fn check_smb_user(user: &str) -> Result<(), IngestError> {
    if user.is_empty() || user.contains('\0') || user.chars().any(char::is_control) {
        return Err(IngestError::store(
            "smb",
            "user",
            "SMB user must be a plain name",
        ));
    }
    Ok(())
}

fn check_smb_domain(domain: &str) -> Result<(), IngestError> {
    let bad = domain.contains('/')
        || domain.contains('\\')
        || domain.contains('\0')
        || domain
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control());
    if bad {
        return Err(IngestError::store(
            "smb",
            domain,
            "SMB domain must be a plain name",
        ));
    }
    Ok(())
}

fn check_share(share: &str) -> Result<(), IngestError> {
    let bad = share.is_empty()
        || share == "."
        || share == ".."
        || share.contains('/')
        || share.contains('\\')
        || share.contains('\0')
        || share.chars().any(char::is_control);
    if bad {
        return Err(IngestError::store(
            "share",
            share,
            "share name must be a single path segment",
        ));
    }
    Ok(())
}

fn check_bucket(bucket: &str) -> Result<(), IngestError> {
    if bucket.is_empty() || bucket.contains('/') || bucket.contains(' ') || bucket.contains('\0') {
        return Err(IngestError::store(
            "bucket",
            bucket,
            "bucket name must be a single path segment",
        ));
    }
    Ok(())
}

fn normalize_prefix(prefix: &str) -> String {
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    }
}

fn empty_rclone_config() -> Result<&'static Path, IngestError> {
    static CONFIG: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = CONFIG.get() {
        return Ok(path);
    }
    let path = std::env::temp_dir().join(format!("albumen-rclone-{}.conf", std::process::id()));
    dest::create_file(&path)?;
    Ok(CONFIG.get_or_init(|| path))
}

fn path_arg(path: &Path) -> Result<&str, IngestError> {
    path.to_str()
        .ok_or_else(|| IngestError::store("path", path.display().to_string(), "path is not utf-8"))
}

fn temp_path(filename: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let safe: String = filename
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(scratch_name_chars())
        .collect();
    std::env::temp_dir().join(format!(
        "albumen-rclone-{nanos}-{n}-{}-{safe}",
        std::process::id()
    ))
}

struct TempPath {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if self.armed {
            let _ = dest::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag_after(flags: &[String], name: &str) -> String {
        let index = flags.iter().position(|flag| flag == name).unwrap();
        flags[index + 1].clone()
    }

    #[test]
    fn verify_record_is_mtime_then_sha256() {
        let (nanos, digest) = parse_verify(
            "1400000000123456789\nabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789\n",
        )
        .unwrap();
        assert_eq!(nanos, "1400000000123456789");
        assert_eq!(digest.len(), 64);
        assert!(parse_verify("only-one-line\n").is_err());
    }

    #[test]
    fn b2_remote_uses_the_b2_backend() {
        let store =
            RcloneStore::b2("/bin/rclone", "account", "key", "albumen-bucket", "roll").unwrap();
        assert_eq!(store.root, ":b2:albumen-bucket/roll/");
        assert_eq!(flag_after(&store.flags, "--b2-account"), "account");
        assert_eq!(flag_after(&store.flags, "--b2-key"), "key");
        let shown = format!("{store:?}");
        assert!(!shown.contains("key"));
        assert!(!shown.contains("account"));
    }

    #[test]
    fn smb_share_is_one_path_segment() {
        let err = RcloneStore::smb("/bin/rclone", "nas", 445, "guest", "secret", "a/b", "")
            .expect_err("slash");
        let text = err.to_string();
        assert!(text.contains("share"), "{text}");
        assert!(!text.contains("secret"));
        assert!(RcloneStore::smb("/bin/rclone", "", 445, "guest", "secret", "photos", "").is_err());
        assert!(
            RcloneStore::smb("/bin/rclone", "nas", 0, "guest", "secret", "photos", "").is_err()
        );
        assert!(RcloneStore::smb(
            "/bin/rclone",
            "nas",
            445,
            "guest",
            "secret",
            "photos",
            "bad domain"
        )
        .is_err());
    }

    #[test]
    fn smb_fake_rclone_verifies_and_leaves_existing_objects() {
        let work = tempfile::tempdir().expect("work");
        let home = work.path().join("home");
        let anchor = work.path().join("anchor");
        let source_dir = work.path().join("source");
        let remote = work.path().join("remote");
        let log_path = work.path().join("commands.jsonl");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&anchor).unwrap();
        fs::create_dir(&source_dir).unwrap();
        fs::create_dir(&remote).unwrap();
        std::env::set_var("ALBUMEN_HOME", &home);
        std::env::set_var("ALBUMEN_FAKE_RCLONE_ROOT", &remote);
        std::env::set_var("ALBUMEN_FAKE_RCLONE_LOG", &log_path);
        std::env::remove_var("ALBUMEN_FAKE_RCLONE_CORRUPT");
        crate::ledger::anchor(&anchor, "export");

        let bin = compile_fake_rclone(work.path());
        let kept = remote.join("kept.bin");
        fs::write(&kept, b"already-stored").unwrap();

        let store = RcloneStore::smb(
            &bin,
            "nas.example",
            445,
            "guest",
            "smb-secret-value",
            "photos",
            "WORKGROUP",
        )
        .expect("smb store");
        assert_eq!(store.root, ":smb:photos/");
        assert_eq!(flag_after(&store.flags, "--smb-host"), "nas.example");
        assert_eq!(flag_after(&store.flags, "--smb-port"), "445");
        assert_eq!(flag_after(&store.flags, "--smb-user"), "guest");
        assert_eq!(flag_after(&store.flags, "--smb-pass"), "obscured");
        assert_eq!(flag_after(&store.flags, "--smb-domain"), "WORKGROUP");
        let shown = format!("{store:?}");
        assert!(!shown.contains("smb-secret-value"), "{shown}");
        assert!(!shown.contains("obscured"), "{shown}");

        let first = write_probe(&source_dir, "probe-a.bin", b"probe-a-bytes");
        let stored = store.put_verified(&first, "probe-a.bin").expect("put");
        assert_eq!(stored.sha256, crate::sha256_hex(&first).unwrap());
        let restored = work.path().join("restored");
        fs::create_dir(&restored).unwrap();
        let back = store
            .get_verified("probe-a.bin", &restored)
            .expect("read back");
        assert_eq!(back.sha256, stored.sha256);
        assert_eq!(
            fs::read(restored.join("probe-a.bin")).unwrap(),
            b"probe-a-bytes"
        );

        fs::write(&first, b"different-bytes").unwrap();
        let again = store
            .put_verified(&first, "probe-a.bin")
            .expect_err("existing object stays");
        assert!(
            matches!(again, IngestError::AlreadyExists { .. }),
            "{again}"
        );
        assert_eq!(
            fs::read(remote.join("probe-a.bin")).unwrap(),
            b"probe-a-bytes"
        );

        fs::remove_file(&first).unwrap();
        let after_source_gone = work.path().join("after-source");
        fs::create_dir(&after_source_gone).unwrap();
        store
            .get_verified("probe-a.bin", &after_source_gone)
            .expect("a source removal leaves the stored object");
        assert_eq!(
            fs::read(after_source_gone.join("probe-a.bin")).unwrap(),
            b"probe-a-bytes"
        );
        let log_so_far = fs::read_to_string(&log_path).unwrap();
        assert!(
            !log_so_far.contains("deletefile"),
            "source removal must not delete the share: {log_so_far}"
        );

        let second = write_probe(&source_dir, "probe-b.bin", b"probe-b-bytes");
        store.put_verified(&second, "probe-b.bin").expect("add");
        assert_eq!(
            fs::read(remote.join("probe-a.bin")).unwrap(),
            b"probe-a-bytes"
        );
        assert_eq!(
            fs::read(remote.join("probe-b.bin")).unwrap(),
            b"probe-b-bytes"
        );
        assert_eq!(fs::read(&kept).unwrap(), b"already-stored");

        std::env::set_var("ALBUMEN_FAKE_RCLONE_CORRUPT", "1");
        let third = write_probe(&source_dir, "probe-c.bin", b"probe-c-bytes");
        let mismatch = store
            .put_verified(&third, "probe-c.bin")
            .expect_err("corrupt read-back");
        match mismatch {
            IngestError::ChecksumMismatch {
                removed,
                expected_sha256,
                actual_sha256,
                ..
            } => {
                assert!(removed);
                assert_ne!(expected_sha256, actual_sha256);
            }
            other => panic!("{other}"),
        }
        assert!(!remote.join("probe-c.bin").exists());
        assert!(!remote.join(".probe-c.bin.albumen-verify").exists());
        assert_eq!(
            fs::read(remote.join("probe-a.bin")).unwrap(),
            b"probe-a-bytes"
        );
        assert_eq!(
            fs::read(remote.join("probe-b.bin")).unwrap(),
            b"probe-b-bytes"
        );
        assert_eq!(fs::read(&kept).unwrap(), b"already-stored");
        assert!(third.is_file());
    }

    fn write_probe(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 0)),
        )
        .unwrap();
        path
    }

    fn compile_fake_rclone(dir: &Path) -> PathBuf {
        let src = dir.join("fake_rclone.rs");
        fs::write(&src, FAKE_RCLONE).unwrap();
        let exe = dir.join(if cfg!(windows) {
            "fake_rclone.exe"
        } else {
            "fake_rclone"
        });
        let output = std::process::Command::new("rustc")
            .arg("--edition=2021")
            .arg("-o")
            .arg(&exe)
            .arg(&src)
            .output()
            .expect("rustc");
        assert!(
            output.status.success(),
            "fake rclone failed to build: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        exe
    }

    const FAKE_RCLONE: &str = r#"
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Ok(path) = env::var("ALBUMEN_FAKE_RCLONE_LOG") {
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{}", serde_line(&args));
        }
    }
    let cmd = args.iter().find(|arg| {
        matches!(
            arg.as_str(),
            "obscure" | "lsf" | "copyto" | "cat" | "deletefile" | "mkdir"
        )
    });
    match cmd.map(String::as_str) {
        Some("obscure") => {
            println!("obscured");
            ExitCode::SUCCESS
        }
        Some("mkdir") => ExitCode::SUCCESS,
        Some("lsf") => list_files(),
        Some("copyto") => copy_to(&args),
        Some("cat") => cat_remote(&args),
        Some("deletefile") => delete_remote(&args),
        _ => {
            let _ = writeln!(io::stderr(), "unknown rclone command");
            ExitCode::from(2)
        }
    }
}

fn serde_line(args: &[String]) -> String {
    let mut out = String::from("[");
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in arg.chars() {
            if ch == '"' || ch == '\\' {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
    }
    out.push(']');
    out
}

fn root() -> PathBuf {
    PathBuf::from(env::var("ALBUMEN_FAKE_RCLONE_ROOT").unwrap_or_default())
}

fn remote_name(token: &str) -> Option<String> {
    let rest = token.strip_prefix(":smb:")?;
    let (_, name) = rest.split_once('/')?;
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn list_files() -> ExitCode {
    let root = root();
    let Ok(entries) = fs::read_dir(&root) else {
        return ExitCode::SUCCESS;
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().map(|kind| kind.is_file()).unwrap_or(false) {
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    for name in names {
        println!("{name}");
    }
    ExitCode::SUCCESS
}

fn arg_after<'a>(args: &'a [String], cmd: &str) -> Option<&'a str> {
    let index = args.iter().position(|arg| arg == cmd)?;
    args.get(index + 1).map(String::as_str)
}

fn copy_to(args: &[String]) -> ExitCode {
    let index = match args.iter().position(|arg| arg == "copyto") {
        Some(index) => index,
        None => return ExitCode::from(2),
    };
    let (Some(src), Some(dest)) = (args.get(index + 1), args.get(index + 2)) else {
        return ExitCode::from(2);
    };
    match (remote_name(src), remote_name(dest)) {
        (None, Some(name)) => upload(Path::new(src), &name),
        (Some(name), None) => download(&name, Path::new(dest)),
        _ => {
            let _ = writeln!(io::stderr(), "copyto needs one local path and one smb path");
            ExitCode::from(2)
        }
    }
}

fn upload(src: &Path, name: &str) -> ExitCode {
    let dest = root().join(name);
    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let corrupt = env::var("ALBUMEN_FAKE_RCLONE_CORRUPT").ok().as_deref() == Some("1")
        && !name.contains("albumen-verify");
    let result = if corrupt {
        fs::write(&dest, b"corrupt-bytes")
    } else {
        fs::copy(src, &dest).map(|_| ())
    };
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr(), "copy failed: {err}");
            ExitCode::from(1)
        }
    }
}

fn download(name: &str, dest: &Path) -> ExitCode {
    let src = root().join(name);
    match fs::copy(&src, dest) {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr(), "not found: {err}");
            ExitCode::from(1)
        }
    }
}

fn cat_remote(args: &[String]) -> ExitCode {
    let Some(token) = arg_after(args, "cat") else {
        return ExitCode::from(2);
    };
    let Some(name) = remote_name(token) else {
        let _ = writeln!(io::stderr(), "not found");
        return ExitCode::from(1);
    };
    match fs::read(root().join(name)) {
        Ok(bytes) => {
            let _ = io::stdout().write_all(&bytes);
            ExitCode::SUCCESS
        }
        Err(_) => {
            let _ = writeln!(io::stderr(), "not found");
            ExitCode::from(1)
        }
    }
}

fn delete_remote(args: &[String]) -> ExitCode {
    let Some(token) = arg_after(args, "deletefile") else {
        return ExitCode::from(2);
    };
    let Some(name) = remote_name(token) else {
        let _ = writeln!(io::stderr(), "not found");
        return ExitCode::from(1);
    };
    match fs::remove_file(root().join(name)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            let _ = writeln!(io::stderr(), "not found");
            ExitCode::from(1)
        }
    }
}
"#;
}
