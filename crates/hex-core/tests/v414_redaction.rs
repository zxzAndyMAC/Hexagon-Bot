#![forbid(unsafe_code)]
use hex_core::{SecretFinding, SecretRedactor};

#[test]
fn v414_identifiers_and_secrets() {
    let mut r = SecretRedactor::new();
    for s in [
        "QA413-manual-pause-1798701560167",
        "QA413_manual_pause_1798701560167",
        "My-app-feature-flag-v20261231",
        "PROJ-1234-fix-login-timeout-20261231",
        "QA413-red-blue-check-1798701560167",
        "Hexagon-v2.0.1-darwin-arm64.tar.gz",
        "Volumes/HexagonBuildCache/dogfood-projects/v413-acoustics-lab/colors413/red.txt",
        "a1B2c3D4-5e6F-4123-9abc-DEf012345678",
    ] {
        assert_eq!(r.inspect(s), Ok(()), "{s}");
        assert_eq!(r.inspect_workspace_source(s), Ok(()), "{s}");
    }
    assert!(
        r.inspect("token=a1B2c3D4-5e6F-4123-9abc-DEf012345678")
            .is_err()
    );
    r.register_canary("QA413-manual-pause-1798701560167");
    assert_eq!(
        r.inspect_workspace_source("QA413-manual-pause-1798701560167"),
        Err(SecretFinding::CanaryMarker)
    );
}
#[test]
fn v414_segmented_keys() {
    let r = SecretRedactor::new();
    for s in [
        "LIVE-aB3dE9fG2hJ5kL8mN1pQ4rS7tU0vW3xY",
        "manual-pause-AbCdEfGhIjKlMnOp-123456",
        "ABCDEFGH-abcdefgh-01234567-IJKLMNOP",
        "foo-bar-9f8e7d6c5b4a3210-baz",
        "foo-bar-0123456789abcdfe-baz",
        "abc-def-ghi-A1b2C3d4E5f6G7h8",
        "api-prod-Xy9Kp2Qm7Vz4Rt8N-2026",
        "MyApp-prod-9f8e7d6c5b4a3210a1b2c3d4",
        "MyService-prod-demo-a1b2c3d4-e5f6a7b8",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    ] {
        assert_eq!(
            r.inspect_workspace_source(s),
            Err(SecretFinding::HighEntropyToken),
            "{s}"
        );
    }
    let mut seed = 414u32;
    for _ in 0..256 {
        let random: String = (0..32)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (if i % 2 == 0 { b'A' } else { b'a' } + (seed >> 24) as u8 % 26) as char
            })
            .collect();
        let key = format!("manual-pause-{random}-123456");
        assert!(r.inspect_workspace_source(&key).is_err());
    }
}
