[... earlier output omitted: 1240 lines, 39384 characters dropped from the start ...]

fn check_sha(sha: &str) -> Result<String, IngestError> {
    if sha.len() != 64 || !sha.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(family(format!("sha256 {sha:?} is not a digest")));
    }
    Ok(sha.to_ascii_lowercase())
}

fn check_album(name: &str) -> Result<(), IngestError> {
    check_filename(name)?;
    if name.len() > 200 {
        return Err(family(format!("album name {name:?} is too long")));
    }
    Ok(())
}

/// A verified original stored in the caller's namespace.
#[derive(Debug, Clone)]
pub struct AddedObject {
    pub sha256: String,
    pub bytes: u64,
    pub mtime_ns: String,
    pub sidecar_sha256: Option<String>,
    pub object_path: PathBuf,
    pub sidecar_path: Option<PathBuf>,
}

fn refuse_inside_library(library: &Path, source: &Path) -> Result<(), IngestError> {
    let library = fs::canonicalize(library).map_err(|err| IngestError::io(library, err))?;
    let source = fs::canonicalize(source).map_err(|err| IngestError::io(source, err))?;
    if source.starts_with(&library) {
        return Err(family(format!(
            "refusing to read {} as a new original from inside the family library",
            source.display()
        )));
    }
    Ok(())
}

fn object_paths(
    library: &Path,
    member: &str,
    sha: &str,
) -> Result<(PathBuf, PathBuf), IngestError> {
    check_member_id(member)?;
    let sha = check_sha(sha)?;
    let hh = &sha[..2];
    let dir = library
        .join("members")
        .join(member)
        .join("objects")
        .join("sha256")
        .join(hh);
    Ok((dir.join(&sha), dir.join(format!("{sha}.sidecar"))))
}

fn place_verified(source: &Path, dest: &Path) -> Result<(), IngestError> {
    if dest.is_file() {
        let existing = sha256_file(dest)?;
        let incoming = sha256_file(source)?;
        if existing != incoming {
            return Err(IngestError::AlreadyExists {
                filename: file_name_str(dest)?,
                destination: dest.display().to_string(),
            });
        }
        return Ok(());
    }
    let mtime = mtime_of(source)?;
    let mut input = File::open(source).map_err(|err| IngestError::io(source, err))?;
    copy_verify_reader(&mut input, source, dest, mtime)?;
    Ok(())
}

/// Copy an original, and an optional sidecar, into the signing member's namespace.
pub fn add_object(
    library: &Path,
    key: &FamilyKey,
    source: &Path,
    sidecar: Option<&Path>,
) -> Result<AddedObject, IngestError> {
    require_writer(library, key, "object")?;
    refuse_inside_library(library, source)?;
    if let Some(sidecar) = sidecar {
        refuse_inside_library(library, sidecar)?;
    }
    let filename = file_name_str(source)?;
    check_filename(&filename)?;
    let sha256 = sha256_hex(source)?;
    let mtime_ns = to_unix_nanos_string(mtime_of(source)?);
    let bytes = fs::metadata(source)
        .map_err(|err| IngestError::io(source, err))?
        .len();
    let (object_path, sidecar_path) = object_paths(library, key.member_id(), &sha256)?;
    let member_root = library.join("members").join(key.member_id());
    if !object_path.starts_with(&member_root) {
        return Err(family(format!(
            "member {} cannot write {}",
            key.member_id(),
            object_path.display()
        )));
    }
    place_verified(source, &object_path)?;
    let sidecar_sha256 = if let Some(sidecar) = sidecar {
        place_verified(sidecar, &sidecar_path)?;
        Some(sha256_hex(sidecar)?)
    } else {
        None
    };
    let stored_sidecar = sidecar_sha256
        .as_deref()
        .map(json_str)
        .unwrap_or(Value::Null);
    let already = manifest_lists_object(
        library,
        key.member_id(),
        &sha256,
        &filename,
        bytes,
        &mtime_ns,
        &sidecar_sha256,
    )?;
    if !already {
        append_record(
            library,
            key,
            "object",
            object(&[
                ("bytes", Value::from(bytes)),
                ("filename", json_str(&filename)),
                ("mtime_ns", json_str(&mtime_ns)),
                ("sha256", json_str(&sha256)),
                ("sidecar_sha256", stored_sidecar),
            ]),
        )?;
    }
    Ok(AddedObject {
        sha256,
        bytes,
        mtime_ns,
        sidecar_sha256,
        object_path,
        sidecar_path: sidecar.map(|_| sidecar_path),
    })
}

fn manifest_lists_object(
    library: &Path,
    member: &str,
    sha: &str,
    filename: &str,
    bytes: u64,
    mtime_ns: &str,
    sidecar: &Option<String>,
) -> Result<bool, IngestError> {
    let json = manifest_json(library)?;
    let value: Value =
        serde_json::from_str(&json).map_err(|err| family(format!("manifest: {err}")))?;
    let Some(list) = value.get("objects").and_then(Value::as_array) else {
        return Ok(false);
    };
    Ok(list.iter().any(|entry| {
        entry.get("member").and_then(Value::as_str) == Some(member)
            && entry.get("sha256").and_then(Value::as_str) == Some(sha)
            && entry.get("filename").and_then(Value::as_str) == Some(filename)
            && entry.get("bytes").and_then(Value::as_u64) == Some(bytes)
            && entry.get("mtime_ns").and_then(Value::as_str) == Some(mtime_ns)
            && entry.get("sidecar_sha256").and_then(Value::as_str) == sidecar.as_deref()
    }))
}

/// Sign an invite for one public key. The token is returned once and is not stored.
pub fn invite(library: &Path, key: &FamilyKey, invitee: &str) -> Result<String, IngestError> {
    check_member_id(invitee)?;
    require_writer(library, key, "invite")?;
    let (library_id, _) = load_genesis(library)?;
    let token = random_bytes::<32>()?;
    let token_hex = encode_hex(&token);
    let token_hash = encode_hex(&sha256_bytes(&token));
    append_record(
        library,
        key,
        "invite",
        object(&[
            (
                "expires_unix_ns",
                Value::from(now_ns().saturating_add(INVITE_TTL_NS)),
            ),
            ("library_id", json_str(&library_id)),
            ("member", json_str(invitee)),
            ("token_hash", json_str(&token_hash)),
        ]),
    )?;
    Ok(token_hex)
}

fn token_hash_of(token_hex: &str) -> Result<String, IngestError> {
    let raw = decode_hex(token_hex)?;
    if raw.len() != 32 {
        return Err(family("family invite token was not accepted"));
    }
    Ok(encode_hex(&sha256_bytes(&raw)))
}

fn find_invite<'a>(chains: &'a [DeviceChain], token_hash: &str) -> Option<&'a SignedRecord> {
    let now = now_ns();
    chains
        .iter()
        .flat_map(|chain| chain.records.iter())
        .find(|record| {
            if record.kind != "invite" {
                return false;
            }
            if body_str(&record.body, "token_hash") != Some(token_hash) {
                return false;
            }
            let expires = record
                .body
                .get("expires_unix_ns")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            expires >= now
        })
}

/// Append hello in the invitee's own namespace.
pub fn join(
    library: &Path,
    key: &FamilyKey,
    token_hex: &str,
    name: &str,
) -> Result<(), IngestError> {
    check_name(name)?;
    let token_hash = token_hash_of(token_hex)?;
    let chains = load_chains(library)?;
    let Some(invite) = find_invite(&chains, &token_hash) else {
        return Err(family("family invite token was not accepted"));
    };
    if body_str(&invite.body, "member") != Some(key.member_id()) {
        return Err(family("family invite token was not accepted"));
    }
    let consumed = chains
        .iter()
        .flat_map(|chain| chain.records.iter())
        .any(|record| {
            record.kind == "admit"
                && body_str(&record.body, "token_hash") == Some(token_hash.as_str())
        });
    if consumed {
        return Err(family("family invite token was not accepted"));
    }
    require_writer(library, key, "hello")?;
    append_record(
        library,
        key,
        "hello",
        object(&[
            ("name", json_str(name)),
            ("token_hash", json_str(&token_hash)),
        ]),
    )?;
    Ok(())
}

/// Admit the invitee. The token hash must match an invite this member signed.
pub fn admit(
    library: &Path,
    key: &FamilyKey,
    member: &str,
    token_hex: &str,
) -> Result<(), IngestError> {
    check_member_id(member)?;
    require_writer(library, key, "admit")?;
    let token_hash = token_hash_of(token_hex)?;
    let chains = load_chains(library)?;
    let invite_ok = chains
        .iter()
        .flat_map(|chain| chain.records.iter())
        .any(|record| {
            record.kind == "invite"
                && record.member == key.member_id()
                && body_str(&record.body, "member") == Some(member)
                && body_str(&record.body, "token_hash") == Some(token_hash.as_str())
        });
    if !invite_ok {
        return Err(family("family invite token was not accepted"));
    }
    let hello_ok = chains
        .iter()
        .flat_map(|chain| chain.records.iter())
        .any(|record| {
            record.kind == "hello"
                && record.member == member
                && body_str(&record.body, "token_hash") == Some(token_hash.as_str())
        });
    if !hello_ok {
        return Err(family(format!(
            "member {member} has not joined with this invite"
        )));
    }
    let already = chains
        .iter()
        .flat_map(|chain| chain.records.iter())
        .any(|record| {
            record.kind == "admit"
                && body_str(&record.body, "token_hash") == Some(token_hash.as_str())
        });
    if already {
        return Ok(());
    }
    append_record(
        library,
        key,
        "admit",
        object(&[
            ("member", json_str(member)),
            ("token_hash", json_str(&token_hash)),
        ]),
    )?;
    Ok(())
}

fn heads_value(library: &Path, member: &str) -> Result<Value, IngestError> {
    let mut heads = Vec::new();
    for device in device_dirs(library, member)? {
        let chain = read_device_chain(library, member, &device)?;
        heads.push(object(&[
            ("device", json_str(&device)),
            ("head", json_str(&chain.head_sha256)),
            ("seq", Value::from(chain.head_seq)),
        ]));
    }
    Ok(Value::Array(heads))
}

/// Revoke a member. Their namespace, bytes, mtime, and sidecars stay.
pub fn revoke(library: &Path, key: &FamilyKey, member: &str) -> Result<(), IngestError> {
    check_member_id(member)?;
    require_writer(library, key, "revoke")?;
    let (_, founder) = load_genesis(library)?;
    let json = manifest_json(library)?;
    let value: Value =
        serde_json::from_str(&json).map_err(|err| family(format!("manifest: {err}")))?;
    let admitter = value
        .get("members")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(member))
        .is_some();
    let allowed = key.member_id() == member || key.member_id() == founder;
    let invited = load_chains(library)?
        .iter()
        .flat_map(|chain| chain.records.iter())
        .any(|record| {
            record.kind == "admit"
                && record.member == key.member_id()
                && body_str(&record.body, "member") == Some(member)
        });
    if !allowed && !invited {
        return Err(family(format!(
            "member {} cannot revoke {member}",
            key.member_id()
        )));
    }
    if !admitter && member != founder && member != key.member_id() {
        return Err(family(format!("member {member} is not in this library")));
    }
    append_record(
        library,
        key,
        "revoke",
        object(&[
            ("heads", heads_value(library, member)?),
            ("member", json_str(member)),
        ]),
    )?;
    Ok(())
}

/// Record a per-viewer hide. The object's bytes are not opened for write.
pub fn hide(
    library: &Path,
    key: &FamilyKey,
    sha256: &str,
    hidden: bool,
) -> Result<(), IngestError> {
    let sha256 = check_sha(sha256)?;
    require_writer(library, key, "hide")?;
    append_record(
        library,
        key,
        "hide",
        object(&[
            ("hidden", Value::Bool(hidden)),
            ("sha256", json_str(&sha256)),
        ]),
    )?;
    Ok(())
}

/// Tombstone one of this member's own objects.
///
/// The removal is a signed record merged through the family manifest. The
/// stored original and sidecar are not opened for write and stay in place,
/// here and on every copy.
pub fn tombstone(library: &Path, key: &FamilyKey, sha256: &str) -> Result<(), IngestError> {
    let sha256 = check_sha(sha256)?;
    require_writer(library, key, "tombstone")?;
    let json = manifest_json(library)?;
    let value: Value =
        serde_json::from_str(&json).map_err(|err| family(format!("manifest: {err}")))?;
    let owns = value
        .get("objects")
        .and_then(Value::as_array)
        .map(|objects| {
            objects.iter().any(|obj| {
                obj.get("member").and_then(Value::as_str) == Some(key.member_id())
                    && obj.get("sha256").and_then(Value::as_str) == Some(sha256.as_str())
            })
        })
        .unwrap_or(false);
    if !owns {
        return Err(family(format!(
            "member {} can tombstone only an object they added; {sha256} stays as it is",
            key.member_id()
        )));
    }
    append_record(
        library,
        key,
        "tombstone",
        object(&[("sha256", json_str(&sha256))]),
    )?;
    Ok(())
}

/// Add a photo to an album by SHA-256. Returns the add id.
pub fn album_add(
    library: &Path,
    key: &FamilyKey,
    album: &str,
    sha256: &str,
) -> Result<String, IngestError> {
    check_album(album)?;
    let sha256 = check_sha(sha256)?;
    require_writer(library, key, "album-add")?;
    let (seq, prev) = next_link(library, key)?;
    let add_id = format!("{}:{}:{seq}", key.member_id(), key.device_id());
    let payload = object(&[
        (
            "body",
            object(&[
                ("add_id", json_str(&add_id)),
                ("album", json_str(album)),
                ("sha256", json_str(&sha256)),
            ]),
        ),
        ("device", json_str(key.device_id())),
        ("kind", json_str("album-add")),
        ("member", json_str(key.member_id())),
        ("prev", json_str(&prev)),
        ("seq", Value::from(seq)),
        ("unix_ns", Value::from(now_ns())),
    ]);
    let bytes = key.sign(&payload)?;
    let path = log_dir(library, key.member_id(), key.device_id()).join(format!("{seq}.json"));
    write_new(&path, &bytes)?;
    Ok(add_id)
}

/// Drop album adds this member has seen. Unnamed concurrent adds stay. Bytes stay.
pub fn album_omit(library: &Path, key: &FamilyKey, add_ids: &[String]) -> Result<(), IngestError> {
    require_writer(library, key, "album-omit")?;
    if add_ids.is_empty() {
        return Err(family("album omit needs the add ids that were seen"));
    }
    for id in add_ids {
        if id.is_empty() || id.len() > 300 || id.chars().any(|ch| ch.is_control()) {
            return Err(family(format!("add id {id:?} is not accepted")));
        }
    }
    append_record(
        library,
        key,
        "album-omit",
        object(&[(
            "add_ids",
            Value::Array(add_ids.iter().map(|id| json_str(id)).collect()),
        )]),
    )?;
    Ok(())
}

/// Append a signed snapshot of the current heads. A moved head makes it stale.
pub fn sign_manifest(library: &Path, key: &FamilyKey) -> Result<String, IngestError> {
    require_writer(library, key, "snapshot")?;
    let (hash, heads) = content_heads(library)?;
    let albums = {
        let json = manifest_json(library)?;
        let value: Value =
            serde_json::from_str(&json).map_err(|err| family(format!("manifest: {err}")))?;
        value
            .get("albums")
            .and_then(Value::as_array)
            .map(|list| {
                Value::Array(
                    list.iter()
                        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
                        .map(json_str)
                        .collect(),
                )
            })
            .unwrap_or_else(|| Value::Array(Vec::new()))
    };
    append_record(
        library,
        key,
        "snapshot",
        object(&[
            ("albums", albums),
            ("heads", heads),
            ("manifest_sha256", json_str(&hash)),
        ]),
    )?;
    manifest_json(library)
}

/// Bucket policy the storage owner can attach. Albumen does not apply it.
pub fn s3_member_policy(
    bucket: &str,
    library_prefix: &str,
    member: &str,
) -> Result<String, IngestError> {
    check_member_id(member)?;
    if bucket.is_empty() || bucket.contains('/') || bucket.contains(' ') {
        return Err(family(format!("bucket {bucket:?} is not accepted")));
    }
    let prefix = library_prefix.trim_matches('/');
    let member_key = if prefix.is_empty() {
        format!("members/{member}/*")
    } else {
        format!("{prefix}/members/{member}/*")
    };
    let read_key = if prefix.is_empty() {
        "*".to_string()
    } else {
        format!("{prefix}/*")
    };
    let policy = object(&[
        ("Version", json_str("2012-10-17")),
        (
            "Statement",
            Value::Array(vec![
                object(&[
                    ("Sid", json_str("AlbumenMemberWriteOwnNamespace")),
                    ("Effect", json_str("Allow")),
                    (
                        "Action",
                        Value::Array(vec![json_str("s3:PutObject"), json_str("s3:DeleteObject")]),
                    ),
                    (
                        "Resource",
                        json_str(&format!("arn:aws:s3:::{bucket}/{member_key}")),
                    ),
                ]),
                object(&[
                    ("Sid", json_str("AlbumenMemberReadLibrary")),
                    ("Effect", json_str("Allow")),
                    ("Action", Value::Array(vec![json_str("s3:GetObject")])),
                    (
                        "Resource",
                        json_str(&format!("arn:aws:s3:::{bucket}/{read_key}")),
                    ),
                ]),
            ]),
        ),
    ]);
    serde_json::to_string_pretty(&policy)
        .map_err(|err| family(format!("could not encode policy: {err}")))
}

/// Put one object under `members/<actor>/`. A key outside that prefix is refused
/// before the backend is called.
pub fn put_family_s3(
    store: &S3Store,
    actor: &str,
    relative: &str,
    source: &Path,
) -> Result<Placed, IngestError> {
    check_member_id(actor)?;
    let prefix = format!("members/{actor}/");
    if !relative.starts_with(&prefix) || relative.contains("..") {
        return Err(family(format!(
            "member {actor} cannot put {relative}; the key is outside their namespace"
        )));
    }
    store.place(source, relative)
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), IngestError> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|err| IngestError::io(dir, err))? {
        let entry = entry.map_err(|err| IngestError::io(dir, err))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| IngestError::io(&path, err))?;
        if file_type.is_symlink() {
            return Err(IngestError::Symlink(path));
        }
        if file_type.is_dir() {
            walk_files(&path, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn relative_from(library: &Path, path: &Path) -> Result<String, IngestError> {
    let relative = path.strip_prefix(library).map_err(|_| {
        family(format!(
            "{} is outside {}",
            path.display(),
            library.display()
        ))
    })?;
    let text = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Ok(text)
}

/// Copy the caller's namespace to S3. Other members' prefixes are not written.
pub fn publish_member_s3(library: &Path, actor: &str, store: &S3Store) -> Result<u64, IngestError> {
    check_member_id(actor)?;
    let root = library.join("members").join(actor);
    let mut files = Vec::new();
    walk_files(&root, &mut files)?;
    files.sort();
    for path in &files {
        let relative = relative_from(library, path)?;
        put_family_s3(store, actor, &relative, path)?;
    }
    Ok(files.len() as u64)
}

/// Append a log record even when the member is revoked. Tests use this to show
/// that a later record is ignored and that no object file is required.
#[cfg(test)]
fn append_ignoring_revoke(
    library: &Path,
    key: &FamilyKey,
    kind: &str,
    body: Value,
) -> Result<PathBuf, IngestError> {
    append_record(library, key, kind, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s3::S3Config;
    use crate::test_support::{write_file, Tmp};
    use std::time::Duration;

    fn fixed_mtime() -> SystemTime {
        UNIX_EPOCH + Duration::new(1_400_000_111, 123_456_789)
    }

    fn setup(tmp: &Tmp) -> (PathBuf, FamilyKey, FamilyKey) {
        let parent = tmp.path().join("parent");
        fs::create_dir_all(&parent).unwrap();
        let founder = create_key(&tmp.path().join("a.key")).unwrap();
        let other = create_key(&tmp.path().join("b.key")).unwrap();
        let library = init_library(&parent, &founder, "ada").unwrap();
        let token = invite(&library, &founder, other.member_id()).unwrap();
        join(&library, &other, &token, "bea").unwrap();
        admit(&library, &founder, other.member_id(), &token).unwrap();
        (library, founder, other)
    }

    fn snapshot_tree(root: &Path) -> Vec<(String, Vec<u8>, SystemTime)> {
        let mut out = Vec::new();
        fn walk(path: &Path, rel: &str, out: &mut Vec<(String, Vec<u8>, SystemTime)>) {
            let meta = fs::symlink_metadata(path).unwrap();
            if meta.is_dir() {
                let mut names: Vec<_> = fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect();
                names.sort();
                for child in names {
                    let name = child.file_name().unwrap().to_string_lossy();
                    let next = if rel.is_empty() {
                        name.to_string()
                    } else {
                        format!("{rel}/{name}")
                    };
                    walk(&child, &next, out);
                }
            } else {
                out.push((
                    rel.to_string(),
                    fs::read(path).unwrap(),
                    meta.modified().unwrap(),
                ));
            }
        }
        walk(root, "", &mut out);
        out
    }

    #[test]
    fn member_cannot_change_another_members_original_or_sidecar() {
        let tmp = Tmp::new();
        let (library, founder, other) = setup(&tmp);
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        let photo = write_file(
            &src,
            "note.txt",
            b"synthetic-family-original",
            fixed_mtime(),
        );
        let sidecar = write_file(&src, "note.xmp", b"<x:xmpmeta synthetic/>", fixed_mtime());
        let added = add_object(&library, &founder, &photo, Some(&sidecar)).unwrap();
        assert_eq!(
            fs::read(&added.object_path).unwrap(),
            b"synthetic-family-original"
        );
        assert_eq!(sha256_hex(&added.object_path).unwrap(), added.sha256);
        let before = snapshot_tree(&library.join("members").join(founder.member_id()));

        hide(&library, &other, &added.sha256, true).unwrap();
        let add_id = album_add(&library, &other, "trip", &added.sha256).unwrap();
        album_omit(&library, &other, &[add_id]).unwrap();
        let revoke_err = revoke(&library, &other, founder.member_id()).unwrap_err();
        assert!(revoke_err.to_string().contains("cannot revoke"));
        let other_src = write_file(&src, "other.txt", b"bea-bytes", fixed_mtime());
        add_object(&library, &other, &other_src, None).unwrap();

        let after = snapshot_tree(&library.join("members").join(founder.member_id()));
        assert_eq!(before, after);
        assert_eq!(sha256_hex(&added.object_path).unwrap(), added.sha256);
        let manifest: Value = serde_json::from_str(&manifest_json(&library).unwrap()).unwrap();
        let hides = manifest.get("hides").unwrap().as_array().unwrap();
        assert!(hides.iter().any(|hide| {
            hide.get("viewer").and_then(Value::as_str) == Some(other.member_id())
                && hide.get("sha256").and_then(Value::as_str) == Some(added.sha256.as_str())
                && hide.get("hidden").and_then(Value::as_bool) == Some(true)
        }));
        assert!(manifest
            .get("objects")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|object| {
                object.get("member").and_then(Value::as_str) == Some(founder.member_id())
                    && object.get("sha256").and_then(Value::as_str) == Some(added.sha256.as_str())
                    && object
                        .get("sidecar_sha256")
                        .and_then(Value::as_str)
                        .is_some()
            }));
    }

    #[test]
    fn revoke_leaves_bytes_and_ignores_a_later_record() {
        let tmp = Tmp::new();
        let (library, founder, other) = setup(&tmp);
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        let photo = write_file(&src, "keep.txt", b"kept-original", fixed_mtime());
        let added = add_object(&library, &other, &photo, None).unwrap();
        let before = snapshot_tree(&library.join("members").join(other.member_id()));
        revoke(&library, &founder, other.member_id()).unwrap();
        let after_revoke = snapshot_tree(&library.join("members").join(other.member_id()));
        assert_eq!(before, after_revoke);
        let err = add_object(
            &library,
            &other,
            &write_file(&src, "new.txt", b"nope", fixed_mtime()),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("revoked"));
        assert_eq!(
            snapshot_tree(&library.join("members").join(other.member_id())),
            before
        );
        let ghost = "ab".repeat(32);
        append_ignoring_revoke(
            &library,
            &other,
            "object",
            object(&[
                ("bytes", Value::from(4)),
                ("filename", json_str("ghost.txt")),
                ("mtime_ns", json_str("1")),
                ("sha256", json_str(&ghost)),
                ("sidecar_sha256", Value::Null),
            ]),
        )
        .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json(&library).unwrap()).unwrap();
        let ignored = manifest
            .get("ignored_after_revoke")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(ignored.iter().any(|entry| {
            entry.get("member").and_then(Value::as_str) == Some(other.member_id())
                && entry.get("kind").and_then(Value::as_str) == Some("object")
        }));
        assert!(!manifest
            .get("objects")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|object| {
                object.get("sha256").and_then(Value::as_str) == Some(ghost.as_str())
            }));
        assert!(manifest
            .get("objects")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|object| {
                object.get("sha256").and_then(Value::as_str) == Some(added.sha256.as_str())
            }));
        assert_eq!(fs::read(&added.object_path).unwrap(), b"kept-original");
    }

    #[test]
    fn album_omit_drops_only_the_named_add() {
        let tmp = Tmp::new();
        let (library, founder, other) = setup(&tmp);
        let seen = album_add(&library, &founder, "trip", &"aa".repeat(32)).unwrap();
        let concurrent = album_add(&library, &other, "trip", &"bb".repeat(32)).unwrap();
        album_omit(&library, &founder, std::slice::from_ref(&seen)).unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json(&library).unwrap()).unwrap();
        let ids: Vec<_> = manifest
            .get("albums")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry.get("id").and_then(Value::as_str))
            .collect();
        assert!(!ids.contains(&seen.as_str()));
        assert!(ids.contains(&concurrent.as_str()));
    }

    #[test]
    fn tampered_record_stops_the_chain_and_keeps_earlier_bytes() {
        let tmp = Tmp::new();
        let (library, founder, _) = setup(&tmp);
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        let photo = write_file(&src, "keep.txt", b"still-here", fixed_mtime());
        let added = add_object(&library, &founder, &photo, None).unwrap();
        hide(&library, &founder, &added.sha256, true).unwrap();
        let log = log_dir(&library, founder.member_id(), founder.device_id());
        let files = list_log_files(&log).unwrap();
        let last = files.last().unwrap().1.clone();
        let mut bytes = fs::read(&last).unwrap();
        let flip = bytes.len() - 1;
        bytes[flip] ^= 0x01;
        fs::write(&last, &bytes).unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json(&library).unwrap()).unwrap();
        assert!(manifest
            .get("objects")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|object| {
                object.get("sha256").and_then(Value::as_str) == Some(added.sha256.as_str())
            }));
        assert!(!manifest
            .get("hides")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|hide| {
                hide.get("sha256").and_then(Value::as_str) == Some(added.sha256.as_str())
            }));
        assert_eq!(fs::read(&added.object_path).unwrap(), b"still-here");
    }

    #[test]
    fn snapshot_is_fresh_until_another_head_moves() {
        let tmp = Tmp::new();
        let (library, founder, other) = setup(&tmp);
        let signed = sign_manifest(&library, &founder).unwrap();
        let manifest: Value = serde_json::from_str(&signed).unwrap();
        assert!(manifest
            .get("snapshots")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|snap| {
                snap.get("member").and_then(Value::as_str) == Some(founder.member_id())
                    && snap.get("fresh").and_then(Value::as_bool) == Some(true)
            }));
        hide(&library, &other, &"cd".repeat(32), true).unwrap();
        let later: Value = serde_json::from_str(&manifest_json(&library).unwrap()).unwrap();
        assert!(later
            .get("snapshots")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|snap| {
                snap.get("member").and_then(Value::as_str) == Some(founder.member_id())
                    && snap.get("fresh").and_then(Value::as_bool) == Some(false)
            }));
    }

    #[test]
    fn refuse_write_root_and_key_mode() {
        let tmp = Tmp::new();
        let (library, _, _) = setup(&tmp);
        let err = refuse_shared_write_root(&library).unwrap_err();
        assert!(err.to_string().contains("family library"));
        let err = refuse_shared_write_root(&library.join("members")).unwrap_err();
        assert!(err.to_string().contains("family library"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = fs::metadata(tmp.path().join("a.key")).unwrap().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn s3_policy_names_only_the_caller_prefix_for_writes() {
        let tmp = Tmp::new();
        let member = create_key(&tmp.path().join("policy.key"))
            .unwrap()
            .member_id()
            .to_string();
        let policy = s3_member_policy("albumen-ingest-test", "family-prefix", &member).unwrap();
        assert!(policy.contains(&format!("members/{member}/*")));
        assert!(policy.contains("s3:PutObject"));
        assert!(policy.contains("s3:GetObject"));
        assert!(!policy.contains("members/ffff"));
    }

    #[test]
    fn s3_namespace_refuses_another_member_and_a_different_body() {
        if std::env::var("ALBUMEN_S3_UNAVAILABLE").ok().as_deref() == Some("1")
            || std::env::var("ALBUMEN_S3_ENDPOINT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .is_none()
        {
            eprintln!("skipping S3: ALBUMEN_S3_ENDPOINT is not set");
            return;
        }
        if std::env::var("ALBUMEN_S3_ENDPOINT").is_err() {
            eprintln!("skipping S3: ALBUMEN_S3_ENDPOINT is not set");
            return;
        }
        let tmp = Tmp::new();
        let (library, founder, other) = setup(&tmp);
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        let photo = write_file(&src, "note.txt", b"s3-original", fixed_mtime());
        let added = add_object(&library, &founder, &photo, None).unwrap();
        let mut config = S3Config::from_env().unwrap();
        config.prefix = format!("family-{}-{}", std::process::id(), now_ns());
        let store = S3Store::connect(config).unwrap();
        let count = publish_member_s3(&library, founder.member_id(), &store).unwrap();
        assert!(count >= 1);
        let relative = relative_from(&library, &added.object_path).unwrap();
        let first = store.read_hash(&relative).unwrap().unwrap();
        let err = put_family_s3(&store, other.member_id(), &relative, &photo).unwrap_err();
        assert!(err.to_string().contains("outside their namespace"));
        assert_eq!(store.read_hash(&relative).unwrap().unwrap(), first);
        let different = write_file(&src, &added.sha256, b"tampered-s3-body", fixed_mtime());
        let err = put_family_s3(&store, founder.member_id(), &relative, &different).unwrap_err();
        assert!(matches!(err, IngestError::AlreadyExists { .. }));
        assert_eq!(store.read_hash(&relative).unwrap().unwrap().0, first.0);
        publish_member_s3(&library, other.member_id(), &store).unwrap();
        assert_eq!(store.read_hash(&relative).unwrap().unwrap(), first);
    }
}
