//! 输入条「+」菜单与外部拖入的加入分流（ADR 0103，components D1「加入分流」）。
//!
//! 宿主原生选择框 / 拖放给的是绝对路径：图片（魔数判，不信扩展名）复制进 inbox 成附件；
//! 其他文件与文件夹成路径块文本——仓内写相对路径，项目外写绝对路径（家目录显示为 `~`）。
//! 项目外路径命中全盘敏感名单 → `Sensitive`；开关关闭 → `Outside`。图片不受开关约束：
//! 负责人亲手选的图是复制进项目，不是给 Agent 开读面。
//! 路径块张数上限（每条 20）按整条消息计，归界面（它才看得见草稿里已有几块）。

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::db::Db;

/// 一条加入的结果，与入参同序。
#[derive(Debug, Clone, Serialize, PartialEq, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ComposerAddition {
    /// 入参原样（toast 里给负责人看是哪一条）。
    pub source: String,
    pub outcome: AddOutcome,
}

#[derive(Debug, Clone, Serialize, PartialEq, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum AddOutcome {
    /// 已复制进 inbox；`preview` 是缩略后的 data URL（附件区与放大层用）。
    Image {
        attach: crate::trace::AttachRef,
        preview: String,
    },
    /// 路径块正文（不含 `#`）；目录带尾 `/`。
    Path {
        path: String,
    },
    /// 项目外且命中全盘敏感名单（ADR 0103）。
    Sensitive,
    /// 项目外且「允许读取项目外的文件」已关。
    Outside,
    /// 路径不存在或不是绝对路径。
    Missing,
    Failed {
        error: String,
    },
}

pub fn add_paths(db: &Db, repo_root: &Path, sources: &[String]) -> Vec<ComposerAddition> {
    let root = repo_root
        .canonicalize()
        .unwrap_or_else(|_| repo_root.to_path_buf());
    let home = crate::outside_read::home();
    sources
        .iter()
        .map(|s| ComposerAddition {
            source: s.clone(),
            outcome: classify(db, repo_root, &root, home.as_deref(), s),
        })
        .collect()
}

fn classify(
    db: &Db,
    repo_root: &Path,
    root: &Path,
    home: Option<&Path>,
    source: &str,
) -> AddOutcome {
    let raw = PathBuf::from(source);
    if !raw.is_absolute() {
        return AddOutcome::Missing;
    }
    let Ok(canon) = raw.canonicalize() else {
        return AddOutcome::Missing;
    };
    let inside = canon.strip_prefix(root).is_ok();
    // 2026-10-26 评审：图片分支曾先于黑名单，`~/.ssh/` 下改名成 .png 的文件、
    // 其他项目 `.hexagon/` 里的截图都能被暂存进请求。黑名单先判；开关仍不管图片（规范 C3）。
    if !inside
        && (crate::outside_read::denied(&canon, home) || crate::tools::sensitive_file_path(&canon))
    {
        return AddOutcome::Sensitive;
    }
    if canon.is_file() && head_is_image(&canon) {
        return stage_image(db, repo_root, &canon);
    }
    let dir = canon.is_dir();
    if let Ok(rel) = canon.strip_prefix(root) {
        let rel = rel.to_string_lossy().replace('\\', "/");
        let path = match (rel.is_empty(), dir) {
            (true, _) => "./".to_string(),
            (false, true) => format!("{rel}/"),
            (false, false) => rel,
        };
        return AddOutcome::Path { path };
    }
    if !crate::outside_read::enabled() {
        return AddOutcome::Outside;
    }
    let shown = display_path(&canon, home);
    AddOutcome::Path {
        path: if dir { format!("{shown}/") } else { shown },
    }
}

/// 家目录前缀写成 `~`（Agent 的读工具认 `~/…`，见 `tools::agent_read_path`）。
fn display_path(p: &Path, home: Option<&Path>) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        None => s,
    }
}

fn head_is_image(p: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 16];
    let n = std::fs::File::open(p)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    crate::tools::sniff_image(&head[..n]).is_some()
}

fn stage_image(db: &Db, repo_root: &Path, p: &Path) -> AddOutcome {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".into());
    let bytes = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) => {
            return AddOutcome::Failed {
                error: e.to_string(),
            }
        }
    };
    match crate::commands::stage_attachment(db, repo_root, &name, &bytes) {
        Ok(attach) => AddOutcome::Image {
            preview: crate::attach_fit::preview_data_url(&bytes, &attach.media_type),
            attach,
        },
        Err(e) => AddOutcome::Failed {
            error: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0d";

    fn fixture() -> (Db, tempfile::TempDir, tempfile::TempDir) {
        let db = Db::open_in_memory().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join("src")).unwrap();
        std::fs::write(repo.path().join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(outside.path().join("spec.pdf"), "%PDF").unwrap();
        std::fs::write(outside.path().join("shot.dat"), PNG).unwrap();
        std::fs::create_dir_all(outside.path().join("My Docs")).unwrap();
        std::fs::create_dir_all(outside.path().join("other/.hexagon")).unwrap();
        (db, repo, outside)
    }

    fn one(db: &Db, repo: &Path, p: &Path) -> AddOutcome {
        add_paths(db, repo, &[p.to_string_lossy().into_owned()])
            .remove(0)
            .outcome
    }

    #[test]
    fn repo_paths_are_relative_and_outside_paths_absolute() {
        let _on = crate::outside_read::test_override(true);
        let (db, repo, outside) = fixture();
        assert_eq!(
            one(&db, repo.path(), &repo.path().join("src/main.rs")),
            AddOutcome::Path {
                path: "src/main.rs".into()
            }
        );
        assert_eq!(
            one(&db, repo.path(), &repo.path().join("src")),
            AddOutcome::Path {
                path: "src/".into()
            }
        );
        let canon = outside.path().canonicalize().unwrap();
        let AddOutcome::Path { path } = one(&db, repo.path(), &outside.path().join("My Docs"))
        else {
            panic!()
        };
        assert!(path.ends_with("My Docs/"), "{path}");
        assert!(
            path.starts_with('/') || path.starts_with('~'),
            "项目外写绝对路径：{path} ({})",
            canon.display()
        );
    }

    #[test]
    fn images_are_staged_by_magic_bytes_even_when_outside_read_is_off() {
        let _off = crate::outside_read::test_override(false);
        let (db, repo, outside) = fixture();
        let AddOutcome::Image { attach, preview } =
            one(&db, repo.path(), &outside.path().join("shot.dat"))
        else {
            panic!("魔数是 PNG 就按图片收")
        };
        assert!(attach.path.starts_with(".hexagon/inbox/"));
        assert!(preview.starts_with("data:image/png;base64,"));
        assert_eq!(
            one(&db, repo.path(), &outside.path().join("spec.pdf")),
            AddOutcome::Outside
        );
    }

    #[test]
    fn protected_outside_paths_and_bad_inputs_are_refused() {
        let _on = crate::outside_read::test_override(true);
        let (db, repo, outside) = fixture();
        assert_eq!(
            one(&db, repo.path(), &outside.path().join("other/.hexagon")),
            AddOutcome::Sensitive
        );
        // 2026-10-26 评审：图片分支曾先于黑名单——密钥目录里的图照样被暂存进请求。
        std::fs::create_dir_all(outside.path().join(".ssh")).unwrap();
        std::fs::write(outside.path().join(".ssh/qr.png"), PNG).unwrap();
        assert_eq!(
            one(&db, repo.path(), &outside.path().join(".ssh/qr.png")),
            AddOutcome::Sensitive
        );
        assert_eq!(
            one(&db, repo.path(), &outside.path().join("nope.txt")),
            AddOutcome::Missing
        );
        assert_eq!(
            add_paths(&db, repo.path(), &["src/main.rs".into()])[0].outcome,
            AddOutcome::Missing,
            "相对路径不收（宿主给的必是绝对路径）"
        );
    }

    #[test]
    fn home_prefix_is_shown_as_tilde() {
        let home = Path::new("/Users/me");
        assert_eq!(
            display_path(Path::new("/Users/me/Documents/a b.pdf"), Some(home)),
            "~/Documents/a b.pdf"
        );
        assert_eq!(display_path(Path::new("/tmp/x"), Some(home)), "/tmp/x");
    }
}
