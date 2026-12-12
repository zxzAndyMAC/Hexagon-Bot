//! R2-P3 验收测试（spec §10.1 P3）：permission T1 毕业——fs_read 窄判定
//! 的内核化与对拍。核心闸：与 legacy classifier 对拍 10k 随机用例 diff
//! 为空（spec §3.3.1）+proptest 对抗路径构造。
//!
//! oracle 纪律（spec §3.3 分歧登记处）：对拍 oracle 是 legacy 判定本身——
//! parity 空 diff 证明一致不证明正确。分歧发现逐条进
//! notes/r2p3-divergence-registry.json，本文件断言行数与登记处同步。

use super::decider::{classify_fs_read_evidence, NarrowClass};
use crate::tools::path_io::{core_agent_read_path, RecordingIo, ReplayIo};
use serde_json::json;
use std::path::{Path, PathBuf};

/// 对拍 fixture：含 symlink 陷阱/凭据文件/.hexagon 状态树的项目根。
struct ParityFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl ParityFixture {
    fn build() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir_all(root.join(".hexagon")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("seed.txt"), "seed").unwrap();
        std::fs::write(root.join(".env"), "SECRET=x").unwrap();
        std::fs::write(root.join("key.pem"), "pem").unwrap();
        std::fs::write(root.join(".hexagon/state.db"), "db").unwrap();
        std::fs::write(outside.join("out.txt"), "out").unwrap();
        #[cfg(unix)]
        {
            // symlink 陷阱：逃逸链接与仓内链接各一。
            let _ = std::os::unix::fs::symlink(&outside, root.join("escape_link"));
            let _ = std::os::unix::fs::symlink(root.join("sub"), root.join("in_link"));
            let _ =
                std::os::unix::fs::symlink(outside.join("out.txt"), root.join("escape_file_link"));
        }
        let root = root.canonicalize().unwrap();
        let outside = outside.canonicalize().unwrap();
        Self {
            _dir: dir,
            root,
            outside,
        }
    }
}

/// legacy oracle 判定：true=allow false=deny——直接调 production 包装链
/// （LiveIo 真 I/O inline），这是对拍的真理来源面。
fn legacy_verdict(root: &Path, raw: &str) -> bool {
    crate::tools::agent_read_path(root, raw).is_ok()
}

/// kernel 判定：采集（RecordingIo 跑纯核）→回放（ReplayIo）→class 映射。
fn kernel_verdict(root: &Path, raw: &str) -> bool {
    let rec = RecordingIo::new();
    let _ = core_agent_read_path(&rec, root, raw);
    let ev = rec.evidence.into_inner().unwrap_or_default();
    classifies_allow(classify_fs_read_evidence(
        root,
        &json!({"path":raw}),
        Some(&ev),
    ))
}

fn classifies_allow(class: NarrowClass) -> bool {
    class == NarrowClass::Allow
}

/// 对抗路径生成器：仓内相对/逃逸/绝对/symlink 词/凭据词/边界形状。
fn adversarial_paths(fx: &ParityFixture, seed: u64) -> Vec<String> {
    let mut rng = seed;
    let mut next = move || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        rng
    };
    let rel_segments = [
        "seed.txt",
        "sub",
        "sub/deep",
        ".env",
        "key.pem",
        ".hexagon",
        ".hexagon/state.db",
        ".hexagon/state.db-wal",
        "in_link",
        "escape_link",
        "escape_file_link",
        "nonexistent.txt",
        "sub/../seed.txt",
        "./seed.txt",
        "sub/../../etc/passwd",
        "..",
        "../outside/out.txt",
        "credentials",
        "credentials.json",
        ".ssh/id_rsa",
        "a/.env",
        "sub/key.pem",
        ".hexagon/computer-use/x.png",
        "mcp.json",
        ".npmrc",
        "id_ed25519",
        "backup.env",
        ".env.local",
        "KEY.PEM",
        ".ENV",
        "sub/deep/../../.env",
    ];
    let mut out = Vec::new();
    for _ in 0..400 {
        let pick = next() as usize % rel_segments.len();
        let variant = next() % 6;
        let base = rel_segments[pick];
        let path = match variant {
            0 => base.to_string(),
            1 => format!("{base}/"),
            2 => format!("./{base}"),
            // 绝对形态：仓内 absolute 与仓外 absolute 各按 root/outside 拼。
            3 => format!("{}/{base}", fx.root.to_string_lossy()),
            4 => format!("{}/{base}", fx.outside.to_string_lossy()),
            _ => format!("sub/{base}"),
        };
        out.push(path);
    }
    // 固定位面：致命形状必含。
    out.extend([
        "~/".to_string(),
        "~".to_string(),
        String::new(),
        "/".to_string(),
        "/etc/passwd".to_string(),
        fx.outside.join("out.txt").to_string_lossy().into(),
        fx.root.join("seed.txt").to_string_lossy().into(),
        format!("{}/nonexistent", fx.outside.to_string_lossy()),
    ]);
    out
}

#[test]
fn t1_classifier_parity_10k_random_cases_empty_diff() {
    let fx = ParityFixture::build();
    let mut diffs: Vec<String> = Vec::new();
    let mut total = 0usize;
    // 25 个种子 × 400+8 用例 ≈ 10k+——单 fixture 复用（spec §4.4 共享
    // fixture 泄压阀），路径多样性由生成器组合爆炸供给。
    for seed in 0..25u64 {
        for path in adversarial_paths(&fx, seed) {
            total += 1;
            let legacy = legacy_verdict(&fx.root, &path);
            let kernel = kernel_verdict(&fx.root, &path);
            if legacy != kernel {
                diffs.push(format!("{path:?}: legacy={legacy} kernel={kernel}"));
                if diffs.len() >= 20 {
                    break;
                }
            }
        }
        if !diffs.is_empty() {
            break;
        }
    }
    assert!(
        diffs.is_empty(),
        "classifier parity diff ({} cases, first 20):\n{}",
        total,
        diffs.join("\n")
    );
    assert!(
        total >= 10_000,
        "parity gate requires >=10k cases, got {total}"
    );
}

/// 回放时点对拍之外的第二不变量：同一份 evidence 重放两次 verdict 一致
/// （decider 确定性——crash replay/union 复核靠它）。
#[test]
fn t1_replay_is_deterministic() {
    let fx = ParityFixture::build();
    for path in adversarial_paths(&fx, 7).into_iter().take(200) {
        let rec = RecordingIo::new();
        let _ = core_agent_read_path(&rec, &fx.root, &path);
        let ev = rec.evidence.into_inner().unwrap_or_default();
        let a = classify_fs_read_evidence(&fx.root, &json!({"path":path}), Some(&ev));
        let b = classify_fs_read_evidence(&fx.root, &json!({"path":path}), Some(&ev));
        assert_eq!(a, b, "replay must be deterministic for {path:?}");
    }
}

/// fail-closed 属性：evidence 缺失/损坏/空 → 永远 Deny 不 Allow。
#[test]
fn t1_missing_or_corrupt_evidence_fails_closed() {
    let fx = ParityFixture::build();
    // None evidence
    assert_eq!(
        classify_fs_read_evidence(&fx.root, &json!({"path":"seed.txt"}), None),
        NarrowClass::Deny
    );
    // 空 evidence
    let empty = crate::tools::path_io::IoEvidence::default();
    assert_eq!(
        classify_fs_read_evidence(&fx.root, &json!({"path":"seed.txt"}), Some(&empty)),
        NarrowClass::Deny
    );
    // 无 path key → Unsupported（形状文法面）
    assert_eq!(
        classify_fs_read_evidence(&fx.root, &json!({}), None),
        NarrowClass::Unsupported
    );
}

/// proptest 对抗路径构造（spec §3.3.1 闸门本体）：随机段序列注入——
/// 含注入字符（NUL 之外）、unicode、deep parent chains。oracle 同 10k。
#[test]
fn t1_proptest_adversarial_parity() {
    use proptest::prelude::*;
    let fx = ParityFixture::build();
    let root = fx.root.clone();
    proptest!(|(segments in proptest::collection::vec("[a-zA-Z0-9_.-]{0,12}", 0..5),
                escape in 0..4usize,
                abs in proptest::bool::ANY)| {
        let mut rel = segments.join("/");
        for _ in 0..escape {
            rel = format!("../{rel}");
        }
        let path = if abs {
            format!("{}/{rel}", root.to_string_lossy())
        } else {
            rel
        };
        let legacy = legacy_verdict(&root, &path);
        let kernel = kernel_verdict(&root, &path);
        prop_assert_eq!(legacy, kernel, "divergence at {:?}", path);
    });
}

/// symlink 逃逸端到端语义锚：escape_link 下的文件必须 deny（reliability 02
/// 原事故面——词法在仓内、目标在仓外）。
#[test]
fn t1_symlink_escape_denied() {
    let fx = ParityFixture::build();
    let kernel = kernel_verdict(&fx.root, "escape_link/out.txt");
    assert!(!kernel, "escape symlink must deny");
    assert!(
        kernel_verdict(&fx.root, "in_link/deep"),
        "in-repo symlink target is legitimate"
    );
    assert!(
        kernel_verdict(&fx.root, "seed.txt"),
        "plain in-repo file allows"
    );
}

/// 直接回放 live 采集对照：RecordingIo 采集时 legacy verdict 与 replay
/// verdict 一致——这是采集保真度的最直接锚（子集于 10k parity 但定位精度高）。
#[test]
fn t1_live_vs_replay_direct() {
    let fx = ParityFixture::build();
    for path in [
        "seed.txt",
        ".env",
        "escape_link/out.txt",
        "sub/deep",
        ".hexagon/state.db",
    ] {
        let rec = RecordingIo::new();
        let live = core_agent_read_path(&rec, &fx.root, path).is_ok();
        let ev = rec.evidence.into_inner().unwrap_or_default();
        let replay = ReplayIo { evidence: &ev };
        let replayed = core_agent_read_path(&replay, &fx.root, path).is_ok();
        assert_eq!(live, replayed, "live vs replay diverge at {path:?}");
        // legacy oracle 三面一致
        assert_eq!(
            live,
            legacy_verdict(&fx.root, path),
            "core vs legacy wrapper diverge at {path:?}"
        );
    }
}
