// SPDX-License-Identifier: Apache-2.0

use crate::dest;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aws_credential_types::provider::SharedCredentialsProvider;
use aws_credential_types::Credentials;
use aws_sdk_s3::config::{
    BehaviorVersion, Builder, Region, RequestChecksumCalculation, ResponseChecksumValidation,
};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::Client;

use crate::checksum::{sha256_file, to_hex};
use crate::discover::{check_filename, file_name_str};
use crate::error::IngestError;
use crate::export::{check_relative, scratch_name_chars, source_fingerprint, ExportDest, Placed};
use crate::local::finalize_verified;
use crate::mtime::{from_unix_nanos_string, mtime_of, to_unix_nanos_string};
use crate::store::{BlobStore, VerifiedObject};

const MTIME_META: &str = "albumen-mtime-ns";
const SHA_META: &str = "albumen-sha256";

/// Connection settings for an S3-compatible store.
///
/// `endpoint` is required so a caller can point at any S3-compatible server.
/// Credentials come from the caller (environment variables at the edge). Debug
/// output redacts them. An endpoint that embeds userinfo is refused so a
/// secret in the URL cannot land in an error.
#[derive(Clone)]
pub struct S3Config {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    pub prefix: String,
    /// `true` puts the bucket in the path. That is the default, and it is what
    /// a custom endpoint such as Garage expects. `ALBUMEN_S3_ADDRESSING=virtual`
    /// uses virtual-hosted bucket names.
    pub path_style: bool,
}

impl std::fmt::Debug for S3Config {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("S3Config")
            .field("endpoint", &endpoint_for_display(&self.endpoint))
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("prefix", &self.prefix)
            .field("access_key", &"<redacted>")
            .field("secret_key", &"<redacted>")
            .finish()
    }
}

impl S3Config {
    /// Read `ALBUMEN_S3_ENDPOINT`, `ALBUMEN_S3_BUCKET`, `ALBUMEN_S3_ACCESS_KEY`,
    /// and `ALBUMEN_S3_SECRET_KEY`. `ALBUMEN_S3_REGION` defaults to `us-east-1`.
    /// `ALBUMEN_S3_PREFIX` defaults to empty. `ALBUMEN_S3_ADDRESSING` defaults
    /// to path-style.
    pub fn from_env() -> Result<Self, IngestError> {
        Ok(Self {
            endpoint: env_required("ALBUMEN_S3_ENDPOINT")?,
            bucket: env_required("ALBUMEN_S3_BUCKET")?,
            region: std::env::var("ALBUMEN_S3_REGION").unwrap_or_else(|_| "us-east-1".to_string()),
            access_key: env_required("ALBUMEN_S3_ACCESS_KEY")?,
            secret_key: env_required("ALBUMEN_S3_SECRET_KEY")?,
            prefix: std::env::var("ALBUMEN_S3_PREFIX").unwrap_or_default(),
            path_style: path_style_from_env()?,
        })
    }
}

/// `path` (the default) or `virtual`. An empty value is path-style.
pub fn path_style_from_env() -> Result<bool, IngestError> {
    match std::env::var("ALBUMEN_S3_ADDRESSING") {
        Err(_) => Ok(true),
        Ok(value) => parse_addressing(&value),
    }
}

pub fn parse_addressing(value: &str) -> Result<bool, IngestError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "path" => Ok(true),
        "virtual" => Ok(false),
        other => Err(IngestError::store(
            "env",
            "ALBUMEN_S3_ADDRESSING",
            format!("use path or virtual, got {other}"),
        )),
    }
}

/// `us-east-1` omits the location constraint. Every other region, including a
/// custom name such as a Garage region, is sent when the bucket is created.
fn bucket_location_constraint(region: &str) -> Option<aws_sdk_s3::types::BucketLocationConstraint> {
    if region.eq_ignore_ascii_case("us-east-1") {
        None
    } else {
        Some(aws_sdk_s3::types::BucketLocationConstraint::from(region))
    }
}

fn env_required(name: &str) -> Result<String, IngestError> {
    std::env::var(name).map_err(|_| IngestError::store("env", name, "variable is not set"))
}

/// S3-compatible store. Call from a non-async context; it owns a Tokio runtime.
///
/// Original mtime is not S3 `Last-Modified` (that is the upload time). It is
/// stored in user metadata `albumen-mtime-ns` as signed Unix nanoseconds and
/// restored on read. The body is uploaded and downloaded unchanged.
pub struct S3Store {
    client: Client,
    runtime: tokio::runtime::Runtime,
    bucket: String,
    endpoint: String,
    prefix: String,
    region: String,
}

impl std::fmt::Debug for S3Store {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("S3Store")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl S3Store {
    pub fn connect(config: S3Config) -> Result<Self, IngestError> {
        if endpoint_embeds_credentials(&config.endpoint) {
            return Err(IngestError::store(
                "connect",
                "s3",
                "endpoint must not embed credentials; pass the access key and secret as environment variables",
            ));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(s3_worker_threads())
            .enable_all()
            .build()
            .map_err(|err| IngestError::store("runtime", &config.bucket, err))?;
        let client_config = Builder::new()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new(config.region.clone()))
            .endpoint_url(config.endpoint.clone())
            .force_path_style(config.path_style)
            .credentials_provider(SharedCredentialsProvider::new(Credentials::new(
                config.access_key,
                config.secret_key,
                None,
                None,
                "albumen-s3",
            )))
            .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
            .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
            .build();
        let client = Client::from_conf(client_config);
        let (host, port) = crate::ledger::endpoint_host_port(&config.endpoint)?;
        crate::ledger::record_anchored_connection("connect", &host, port)?;
        let store = Self {
            client,
            runtime,
            bucket: config.bucket,
            endpoint: config.endpoint,
            prefix: normalize_prefix(&config.prefix),
            region: config.region,
        };
        store.block_on(store.ensure_bucket())?;
        Ok(store)
    }

    fn block_on<T>(&self, future: impl std::future::Future<Output = T>) -> T {
        self.runtime.block_on(future)
    }

    fn key(&self, filename: &str) -> String {
        format!("{}{filename}", self.prefix)
    }

    async fn ensure_bucket(&self) -> Result<(), IngestError> {
        // A bucket that is already there is ready. Creating it again is only
        // for a fresh test server. A key that can write objects and cannot
        // create buckets still proceeds when the bucket exists.
        if self.bucket_head_ok().await {
            return Ok(());
        }
        let mut create = self.client.create_bucket().bucket(&self.bucket);
        if let Some(constraint) = bucket_location_constraint(&self.region) {
            create = create.create_bucket_configuration(
                aws_sdk_s3::types::CreateBucketConfiguration::builder()
                    .location_constraint(constraint)
                    .build(),
            );
        }
        match create.send().await {
            Ok(_) => Ok(()),
            Err(err) if sdk_already_exists(&err) => Ok(()),
            Err(err) => {
                if self.bucket_head_ok().await {
                    return Ok(());
                }
                Err(IngestError::store(
                    "create bucket",
                    &self.bucket,
                    format!("{err}; endpoint {}", endpoint_for_display(&self.endpoint)),
                ))
            }
        }
    }

    async fn bucket_head_ok(&self) -> bool {
        self.client
            .head_bucket()
            .bucket(&self.bucket)
            .send()
            .await
            .is_ok()
    }
}

impl BlobStore for S3Store {
    fn put_verified(&self, source: &Path, filename: &str) -> Result<VerifiedObject, IngestError> {
        check_filename(filename)?;
        self.write_new(source, filename)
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
        let key = self.key(filename);
        self.block_on(async {
            let object = self
                .client
                .get_object()
                .bucket(&self.bucket)
                .key(&key)
                .send()
                .await
                .map_err(|err| IngestError::store("get", filename, err))?;
            let meta = object.metadata().cloned().unwrap_or_default();
            let Some(mtime_string) = meta.get(MTIME_META).cloned() else {
                return Err(IngestError::MissingObjectMetadata {
                    key: key.clone(),
                    field: MTIME_META.to_string(),
                });
            };
            let Some(expected_hex) = meta.get(SHA_META).cloned() else {
                return Err(IngestError::MissingObjectMetadata {
                    key,
                    field: SHA_META.to_string(),
                });
            };
            let expected = parse_hex32(&expected_hex, filename)?;
            let mtime = from_unix_nanos_string(&mtime_string, filename)?;

            let mut guard = TempFile {
                path: dest.clone(),
                armed: true,
            };
            let mut output = dest::open_new(&dest)?;
            let mut body = object.body;
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|err| IngestError::store("get body", filename, err))?;
                std::io::Write::write_all(&mut output, &chunk)
                    .map_err(|err| IngestError::io(&dest, err))?;
            }
            // One fsync covers the downloaded bytes and the preserved mtime.
            // finalize_verified reads the destination back and checks both.
            let expected_mtime = crate::mtime::representable_mtime(mtime);
            dest::set_mtime_on(&output, &dest, expected_mtime)?;
            output
                .sync_all()
                .map_err(|err| IngestError::io(&dest, err))?;
            drop(output);

            let record = finalize_verified(&dest, filename, &expected, mtime)?;
            guard.armed = false;
            Ok(record)
        })
    }

    fn delete(&self, filename: &str) -> Result<(), IngestError> {
        check_filename(filename)?;
        let key = self.key(filename);
        self.block_on(self.delete_object(&key))
    }
}

impl S3Store {
    fn write_new(&self, source: &Path, key_suffix: &str) -> Result<VerifiedObject, IngestError> {
        if !source.is_file() {
            return Err(IngestError::NotAFile(source.to_path_buf()));
        }
        let source_name = file_name_str(source)?;
        let last = key_suffix.rsplit('/').next().unwrap_or(key_suffix);
        if source_name != last {
            return Err(IngestError::FilenameMismatch {
                source_name,
                requested: key_suffix.to_string(),
            });
        }
        let mtime = mtime_of(source)?;
        let expected = sha256_file(source)?;
        let expected_hex = to_hex(&expected);
        let mtime_string = to_unix_nanos_string(mtime);
        let key = self.key(key_suffix);
        let len = fs::metadata(source)
            .map_err(|err| IngestError::io(source, err))?
            .len();
        let display = key_suffix.to_string();

        self.block_on(async {
            if self.object_exists(&key).await? {
                return Err(IngestError::AlreadyExists {
                    filename: display.clone(),
                    destination: self.destination(&key),
                });
            }
            let body = ByteStream::from_path(source)
                .await
                .map_err(|err| IngestError::store("read", &display, err))?;
            // If-None-Match: * stores the object only when the key is absent.
            // A race that finds an existing object returns AlreadyExists and
            // leaves that object in place.
            let put = self
                .client
                .put_object()
                .bucket(&self.bucket)
                .key(&key)
                .content_length(i64::try_from(len).unwrap_or(i64::MAX))
                .content_type("application/octet-stream")
                .metadata(MTIME_META, &mtime_string)
                .metadata(SHA_META, &expected_hex)
                .if_none_match("*")
                .body(body)
                .send()
                .await;
            if let Err(err) = put {
                if sdk_precondition(&err) {
                    return Err(IngestError::AlreadyExists {
                        filename: display.clone(),
                        destination: self.destination(&key),
                    });
                }
                return Err(IngestError::store("put", &display, err));
            }

            let head = self
                .client
                .head_object()
                .bucket(&self.bucket)
                .key(&key)
                .send()
                .await
                .map_err(|err| IngestError::store("head", &display, err))?;
            let meta = head.metadata().cloned().unwrap_or_default();
            if meta.get(MTIME_META) != Some(&mtime_string)
                || meta.get(SHA_META) != Some(&expected_hex)
            {
                self.delete_object(&key).await?;
                return Err(IngestError::MissingObjectMetadata {
                    key: key.clone(),
                    field: "albumen-mtime-ns or albumen-sha256 was not stored".to_string(),
                });
            }

            let downloaded = self.download_to_temp(&key, &display).await?;
            let actual = match sha256_file(&downloaded) {
                Ok(hash) => hash,
                Err(err) => {
                    let _ = dest::remove_file(&downloaded);
                    self.delete_object(&key).await?;
                    return Err(err);
                }
            };
            let _ = dest::remove_file(&downloaded);
            if actual != expected {
                let removed = self.delete_object(&key).await.is_ok();
                return Err(IngestError::checksum_mismatch(
                    &display,
                    expected_hex,
                    to_hex(&actual),
                    self.destination(&key),
                    removed,
                ));
            }
            Ok(VerifiedObject {
                filename: display,
                sha256: expected_hex,
                byte_len: len,
                mtime,
                sha256_verify_ms: 0,
            })
        })
    }

    #[cfg(test)]
    pub(crate) fn object_etag(&self, relative: &str) -> Result<String, IngestError> {
        check_relative(relative)?;
        let key = self.key(relative);
        self.block_on(async {
            let head = self
                .client
                .head_object()
                .bucket(&self.bucket)
                .key(&key)
                .send()
                .await
                .map_err(|err| IngestError::store("head", relative, err))?;
            Ok(head.e_tag().unwrap_or("").to_string())
        })
    }

    async fn existing_hash(
        &self,
        key: &str,
        display: &str,
    ) -> Result<Option<(String, u64)>, IngestError> {
        if !self.object_exists(key).await? {
            return Ok(None);
        }
        let downloaded = self.download_to_temp(key, display).await?;
        let hash = match sha256_file(&downloaded) {
            Ok(hash) => hash,
            Err(err) => {
                let _ = dest::remove_file(&downloaded);
                return Err(err);
            }
        };
        let len = match fs::metadata(&downloaded) {
            Ok(meta) => meta.len(),
            Err(err) => {
                let _ = dest::remove_file(&downloaded);
                return Err(IngestError::io(&downloaded, err));
            }
        };
        let _ = dest::remove_file(&downloaded);
        Ok(Some((to_hex(&hash), len)))
    }

    fn destination(&self, key: &str) -> String {
        format!("s3://{}/{}", self.bucket, key)
    }

    async fn object_exists(&self, key: &str) -> Result<bool, IngestError> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(err) if sdk_missing(&err) => Ok(false),
            Err(err) => Err(IngestError::store("head", key, err)),
        }
    }

    async fn delete_object(&self, key: &str) -> Result<(), IngestError> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|err| IngestError::store("delete", key, err))?;
        Ok(())
    }

    async fn download_to_temp(&self, key: &str, filename: &str) -> Result<PathBuf, IngestError> {
        let path = temp_path(filename);
        let object = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|err| IngestError::store("read-back", filename, err))?;
        let mut output = dest::create_file(&path)?;
        let mut body = object.body;
        let result = async {
            while let Some(chunk) = body.next().await {
                let chunk =
                    chunk.map_err(|err| IngestError::store("read-back body", filename, err))?;
                std::io::Write::write_all(&mut output, &chunk)
                    .map_err(|err| IngestError::io(&path, err))?;
            }
            output
                .sync_all()
                .map_err(|err| IngestError::io(&path, err))?;
            Ok::<(), IngestError>(())
        }
        .await;
        if let Err(err) = result {
            let _ = dest::remove_file(&path);
            return Err(err);
        }
        Ok(path)
    }
}

impl ExportDest for S3Store {
    fn place(&self, source: &Path, relative: &str) -> Result<Placed, IngestError> {
        check_relative(relative)?;
        let (source_hash, source_len) = source_fingerprint(source)?;
        let key = self.key(relative);
        if let Some((hash, len)) = self.block_on(self.existing_hash(&key, relative))? {
            if hash == source_hash && len == source_len {
                return Ok(Placed {
                    object: VerifiedObject {
                        filename: relative.to_string(),
                        sha256: hash,
                        byte_len: len,
                        mtime: mtime_of(source)?,
                        sha256_verify_ms: 0,
                    },
                    copied: false,
                });
            }
            return Err(IngestError::AlreadyExists {
                filename: relative.to_string(),
                destination: self.destination(&key),
            });
        }
        let object = self.write_new(source, relative)?;
        Ok(Placed {
            object,
            copied: true,
        })
    }

    fn read_hash(&self, relative: &str) -> Result<Option<(String, u64)>, IngestError> {
        check_relative(relative)?;
        let key = self.key(relative);
        self.block_on(self.existing_hash(&key, relative))
    }

    fn list(&self) -> Result<Vec<String>, IngestError> {
        self.block_on(async {
            let mut token: Option<String> = None;
            let mut out = Vec::new();
            loop {
                let mut request = self
                    .client
                    .list_objects_v2()
                    .bucket(&self.bucket)
                    .prefix(&self.prefix);
                if let Some(token) = &token {
                    request = request.continuation_token(token);
                }
                let page = request
                    .send()
                    .await
                    .map_err(|err| IngestError::store("list", &self.prefix, err))?;
                for object in page.contents() {
                    let Some(key) = object.key() else {
                        continue;
                    };
                    let Some(relative) = key.strip_prefix(&self.prefix) else {
                        continue;
                    };
                    if !relative.is_empty() {
                        out.push(relative.to_string());
                    }
                }
                if page.is_truncated().unwrap_or(false) {
                    match page.next_continuation_token() {
                        Some(next) => token = Some(next.to_string()),
                        None => break,
                    }
                } else {
                    break;
                }
            }
            out.sort();
            Ok(out)
        })
    }

    fn remove_placed(&self, relative: &str) -> Result<(), IngestError> {
        check_relative(relative)?;
        let key = self.key(relative);
        self.block_on(self.delete_object(&key))
    }
}

/// Soft default: one Tokio worker per CPU. `ALBUMEN_S3_WORKERS` overrides it.
/// There is no compiled maximum.
fn s3_worker_threads() -> usize {
    if let Ok(text) = std::env::var("ALBUMEN_S3_WORKERS") {
        if let Ok(value) = text.parse::<usize>() {
            if value >= 1 {
                return value;
            }
        }
    }
    std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2)
}

fn normalize_prefix(prefix: &str) -> String {
    if prefix.is_empty() {
        String::new()
    } else if prefix.ends_with('/') {
        prefix.to_string()
    } else {
        format!("{prefix}/")
    }
}

fn sdk_already_exists(err: &impl std::fmt::Debug) -> bool {
    let text = format!("{err:?}");
    text.contains("BucketAlreadyOwnedByYou") || text.contains("BucketAlreadyExists")
}

fn sdk_missing(err: &impl std::fmt::Debug) -> bool {
    let text = format!("{err:?}");
    text.contains("NotFound") || text.contains("NoSuchKey") || text.contains("404")
}

fn sdk_precondition(err: &impl std::fmt::Debug) -> bool {
    format!("{err:?}").contains("PreconditionFailed")
}

fn endpoint_embeds_credentials(endpoint: &str) -> bool {
    let rest = endpoint
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(endpoint);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .contains('@')
}

fn endpoint_for_display(endpoint: &str) -> String {
    if endpoint_embeds_credentials(endpoint) {
        "<redacted>".to_string()
    } else {
        endpoint.to_string()
    }
}

fn parse_hex32(value: &str, filename: &str) -> Result<[u8; 32], IngestError> {
    if value.len() != 64 || !value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(IngestError::store(
            "parse sha256",
            filename,
            format!("invalid albumen-sha256 value {value:?}"),
        ));
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).expect("checked hex");
    }
    Ok(out)
}

fn temp_path(filename: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_nanos();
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
        "albumen-s3-{nanos}-{n}-{}-{safe}",
        std::process::id()
    ))
}

struct TempFile {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = dest::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> S3Config {
        S3Config {
            endpoint: "http://127.0.0.1:9".to_string(),
            bucket: "albumen-test".to_string(),
            region: "us-east-1".to_string(),
            access_key: "access-value-12345678".to_string(),
            secret_key: "secret-value-12345678".to_string(),
            prefix: String::new(),
            path_style: true,
        }
    }

    #[test]
    fn debug_output_redacts_credentials() {
        let mut embedded = sample_config();
        embedded.endpoint =
            "http://access-value-12345678:secret-value-12345678@127.0.0.1:9".to_string();
        for config in [sample_config(), embedded] {
            let text = format!("{config:?}");
            assert!(!text.contains("access-value-12345678"), "{text}");
            assert!(!text.contains("secret-value-12345678"), "{text}");
            assert!(text.contains("<redacted>"), "{text}");
        }
    }

    #[test]
    fn an_endpoint_with_userinfo_is_refused_without_echoing_it() {
        let mut config = sample_config();
        config.endpoint =
            "http://access-value-12345678:secret-value-12345678@127.0.0.1:9".to_string();
        let err = S3Store::connect(config).unwrap_err();
        let text = err.to_string();
        assert!(!text.contains("secret-value-12345678"), "{text}");
        assert!(!text.contains("access-value-12345678"), "{text}");
        assert!(text.contains("must not embed credentials"), "{text}");
    }

    #[test]
    fn addressing_defaults_to_path_and_names_virtual() {
        assert!(parse_addressing("").unwrap());
        assert!(parse_addressing("path").unwrap());
        assert!(parse_addressing("PATH").unwrap());
        assert!(!parse_addressing("virtual").unwrap());
        assert!(parse_addressing("garage").is_err());
    }

    #[test]
    fn a_custom_region_is_a_location_constraint_and_us_east_1_is_not() {
        assert!(bucket_location_constraint("us-east-1").is_none());
        assert!(bucket_location_constraint("US-EAST-1").is_none());
        let garage = bucket_location_constraint("garage").unwrap();
        assert_eq!(garage.as_str(), "garage");
    }

    #[test]
    fn a_precondition_failure_names_an_existing_object() {
        assert!(sdk_precondition(&"PreconditionFailed"));
        assert!(!sdk_precondition(&"NoSuchKey"));
    }
}
