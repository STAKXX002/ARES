use crate::ai::groq::{
    curl_args, curl_stdin_config, escape_curl_value, parse_response, request_body, route,
    GROQ_ENDPOINT,
};
use crate::secret::{
    keyring_lookup, read_key_file, resolve_groq_key, validate_and_normalize_key, FileKeyState,
    KeySource, KeyringLookup, SECRET_TOOL_MISSING_MSG,
};
use crate::tests::util::TempDir;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

const FAKE_KEY: &str = "gsk_FAKEKEYFORTESTS0123456789abcdefghij";

fn write_exec(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    let mut perms = fs::metadata(&p).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&p, perms).unwrap();
    p
}

#[test]
fn request_schema_meets_groq_strict_mode_with_nullable_required_repo() {
    let body_str = request_body("openai/gpt-oss-20b", "aliased prompt");
    let body: Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(body["model"], "openai/gpt-oss-20b");
    assert_eq!(body["response_format"]["type"], "json_schema");
    let js = &body["response_format"]["json_schema"];
    assert_eq!(js["strict"], true);
    let schema = &js["schema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);

    let props = schema["properties"].as_object().unwrap();
    let req: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for key in props.keys() {
        assert!(req.contains(&key.as_str()), "missing {key} in required");
    }
    assert!(req.contains(&"repo"), "repo must be required");
    assert_eq!(
        schema["properties"]["repo"]["type"],
        serde_json::json!(["string", "null"])
    );
}

#[test]
fn curl_args_and_stdin_keep_key_and_prompt_out_of_argv() {
    let args = curl_args(30);
    assert_eq!(args[0], "-q");
    assert!(args.windows(2).any(|w| w == ["--proto", "=https"]));
    assert!(args.contains(&"--tlsv1.2".to_string()));
    assert!(args.contains(&GROQ_ENDPOINT.to_string()));
    assert!(args.windows(2).any(|w| w == ["-K", "-"]));
    let joined = args.join(" ");
    assert!(!joined.contains(FAKE_KEY));

    let body = request_body("openai/gpt-oss-20b", "hello \"world\" \\ slash");
    let cfg = curl_stdin_config(FAKE_KEY, &body);
    assert!(cfg.contains(&format!("header = \"Authorization: Bearer {FAKE_KEY}\"")));
    assert!(cfg.contains(&format!("data-raw = \"{}\"", escape_curl_value(&body))));
}

#[test]
fn parse_response_extracts_content_and_rejects_bad_shapes() {
    let ok = br#"{"choices":[{"message":{"content":"{\"action\":\"attention\",\"repo\":null}"}}]}"#;
    assert_eq!(
        parse_response(ok).unwrap(),
        r#"{"action":"attention","repo":null}"#
    );
    assert!(parse_response(b"not json").is_err());
    assert!(parse_response(br#"{"choices":[]}"#).is_err());
    assert!(parse_response(br#"{"choices":[{"message":{}}]}"#).is_err());
}

#[test]
fn route_passes_key_on_stdin_never_argv_and_redacts_errors() {
    let t = TempDir::new();
    let argv_log = t.path().join("argv.log");
    let stdin_log = t.path().join("stdin.log");
    let fake_curl = write_exec(
        t.path(),
        "fake-curl",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\nprintf '%s' '{{\"choices\":[{{\"message\":{{\"content\":\"{{\\\"action\\\":\\\"neglected\\\",\\\"repo\\\":null}}\"}}}}]}}'\n",
            argv_log.display(),
            stdin_log.display()
        ),
    );
    let got = route(
        &fake_curl,
        FAKE_KEY,
        "openai/gpt-oss-20b",
        "aliased question",
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(got, r#"{"action":"neglected","repo":null}"#);

    let argv = fs::read_to_string(&argv_log).unwrap();
    let stdin = fs::read_to_string(&stdin_log).unwrap();
    assert!(!argv.contains(FAKE_KEY), "key leaked into argv: {argv}");
    assert!(
        !argv.contains("aliased question"),
        "prompt leaked into argv"
    );
    assert!(stdin.contains(&format!("Authorization: Bearer {FAKE_KEY}")));
    assert!(stdin.contains("aliased question"));

    let err_curl = write_exec(
        t.path(),
        "err-curl",
        &format!("#!/bin/sh\ncat >/dev/null\nprintf 'bad key %s' '{FAKE_KEY}'\nexit 22\n"),
    );
    let err = route(
        &err_curl,
        FAKE_KEY,
        "openai/gpt-oss-20b",
        "q",
        Duration::from_secs(5),
    )
    .unwrap_err();
    assert!(!err.contains(FAKE_KEY), "key leaked into error: {err}");
    assert!(err.contains("[redacted]"), "{err}");
}

#[test]
fn validate_and_key_file_reject_symlinks_loose_perms_and_bad_keys() {
    assert_eq!(
        validate_and_normalize_key(&format!("{FAKE_KEY}\r\n")),
        Ok(FAKE_KEY.to_string())
    );
    for bad in [
        "",
        "\n",
        "has space",
        "has\"quote",
        "has\\slash",
        "has\x07ctrl",
        "line1\nline2",
    ] {
        let e = validate_and_normalize_key(bad).unwrap_err();
        if !bad.is_empty() && !bad.trim().is_empty() {
            assert!(!e.contains(bad), "error leaked raw value: {e}");
        }
    }

    let t = TempDir::new();
    let good = t.path().join("good_key");
    fs::write(&good, format!("{FAKE_KEY}\n")).unwrap();
    fs::set_permissions(&good, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read_key_file(&good), FileKeyState::Valid(FAKE_KEY.into()));

    let grp = t.path().join("grp_key");
    fs::write(&grp, FAKE_KEY).unwrap();
    fs::set_permissions(&grp, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(matches!(read_key_file(&grp), FileKeyState::Unsafe(_)));

    let world = t.path().join("world_key");
    fs::write(&world, FAKE_KEY).unwrap();
    fs::set_permissions(&world, fs::Permissions::from_mode(0o604)).unwrap();
    assert!(matches!(read_key_file(&world), FileKeyState::Unsafe(_)));

    let link = t.path().join("link_key");
    std::os::unix::fs::symlink(&good, &link).unwrap();
    assert!(matches!(read_key_file(&link), FileKeyState::Unsafe(ref m) if m.contains("symlink")));

    let bad_file = t.path().join("bad_key");
    fs::write(&bad_file, "bad\"key\n").unwrap();
    fs::set_permissions(&bad_file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        matches!(read_key_file(&bad_file), FileKeyState::Unsafe(ref m) if !m.contains("bad\"key"))
    );
}

#[test]
fn key_lookup_order_and_shared_validation_and_secret_tool_timeout() {
    let t = TempDir::new();
    let file = t.path().join("groq_key");
    fs::write(&file, format!("{FAKE_KEY}_FILE\n")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();

    let fake_kr = write_exec(
        t.path(),
        "fake-st",
        &format!("#!/bin/sh\nprintf '%s\\n' '{FAKE_KEY}_KR'\n"),
    );

    // 1. Env wins over keyring and file.
    let (k, src) =
        resolve_groq_key(Some(&format!("{FAKE_KEY}_ENV\n")), &fake_kr, Some(&file)).unwrap();
    assert_eq!(k, format!("{FAKE_KEY}_ENV"));
    assert_eq!(src, KeySource::Env);

    // 2. Invalid env is rejected (not silently ignored).
    assert!(resolve_groq_key(Some("bad\"env"), &fake_kr, Some(&file)).is_err());

    // 3. Keyring wins over file.
    let (k, src) = resolve_groq_key(None, &fake_kr, Some(&file)).unwrap();
    assert_eq!(k, format!("{FAKE_KEY}_KR"));
    assert_eq!(src, KeySource::Keyring);

    // 4. Keyring invalid value is rejected.
    let bad_kr = write_exec(t.path(), "bad-st", "#!/bin/sh\nprintf 'bad\\\\key\\n'\n");
    assert!(resolve_groq_key(None, &bad_kr, Some(&file)).is_err());

    // 5. Missing secret-tool falls back to key file.
    let (k, src) =
        resolve_groq_key(None, Path::new("/nonexistent/secret-tool"), Some(&file)).unwrap();
    assert_eq!(k, format!("{FAKE_KEY}_FILE"));
    assert_eq!(src, KeySource::File(file));

    // 6. Timeout prevents hanging on a locked keyring.
    let slow_kr = write_exec(t.path(), "slow-st", "#!/bin/sh\nsleep 2\n");
    match keyring_lookup(&slow_kr, Duration::from_millis(150)) {
        KeyringLookup::Error(msg) => assert!(msg.contains("timed out"), "{msg}"),
        other => panic!("expected timeout error, got {other:?}"),
    }

    // 7. Missing secret-tool returns MissingTool with install hint constant.
    assert_eq!(
        keyring_lookup(
            Path::new("/nonexistent/secret-tool"),
            Duration::from_secs(1)
        ),
        KeyringLookup::MissingTool
    );
    assert!(SECRET_TOOL_MISSING_MSG.contains("sudo apt install libsecret-tools"));
}

#[test]
fn keyring_store_passes_stripped_key_on_stdin_never_argv() {
    let t = TempDir::new();
    let argv_log = t.path().join("st_argv.log");
    let stdin_log = t.path().join("st_stdin.log");
    let fake_st = write_exec(
        t.path(),
        "fake-store",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\n",
            argv_log.display(),
            stdin_log.display()
        ),
    );
    crate::secret::keyring_store(&fake_st, &format!("{FAKE_KEY}\r\n"), Duration::from_secs(5))
        .unwrap();
    let argv = fs::read_to_string(&argv_log).unwrap();
    let stdin = fs::read_to_string(&stdin_log).unwrap();
    assert!(!argv.contains(FAKE_KEY), "key leaked into argv: {argv}");
    assert!(argv.contains("store"), "{argv}");
    assert_eq!(stdin, FAKE_KEY, "trailing newline must be stripped");
}
