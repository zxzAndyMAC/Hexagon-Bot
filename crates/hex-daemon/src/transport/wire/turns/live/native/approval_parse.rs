//! Session-control authority remains exact even in the absence of a workspace.
use super::*;
use hex_core::{SecretRedactor as Red, ToolRiskClass as Risk};
use serde_json::Value;

pub(super) const MAX_PAYLOAD: usize = 512 * 1024;
pub(super) const MAX_CMD: usize = 4096;

#[derive(PartialEq)]
pub(super) enum Operation {
    Read(Vec<String>),
    DirectWrite(Vec<String>, String, bool),
    DirectCommand(String, String, Option<String>, Risk, bool),
    UnknownMutating(Vec<String>, String, Option<String>, Option<String>),
}

pub(super) fn array(v: &Value) -> Result<&[Value]> {
    if v.is_null() {
        return Ok(&[]);
    }
    v.as_array()
        .filter(|a| a.len() <= 64)
        .map(Vec::as_slice)
        .ok_or(Error::Invalid)
}

pub(super) fn parse_unbound_session_control_mcp(r: &Value, red: &Red) -> Result<Option<Operation>> {
    let tc = &r["toolCall"];
    let (name, args) = if tc.is_object() {
        (&tc["name"], &tc["rawInput"])
    } else {
        (&r["tool_name"], &r["input"])
    };
    let Some(tool) = name.as_str().and_then(|n| n.strip_prefix("mcp__ade__")) else {
        return Ok(None);
    };
    let question = tool == "ask_question";
    if !question
        && !matches!(tool, "hex_session_rotate" | "hex_session_policy_set")
        && !crate::mcp::ade_server::GroupCoordBinding::is_group_tool(tool)
    {
        return Ok(None);
    }
    if tc.is_object() {
        require(r["tool_name"].is_null() && matches!(tc["kind"].as_str(), Some("mcp" | "other")))?;
        require(tc["args"].is_null() || tc["args"] == *args)?;
        for key in ["locations", "content"] {
            require(array(&tc[key])?.is_empty())?;
        }
        for meta in [&tc["_meta"], &r["_meta"]] {
            for k in ["tool_name", "toolName"] {
                require(meta.get(k).is_none_or(|v| v == name))?;
            }
        }
    }
    require(r["item"].is_null() && r["request"].is_null())?;
    action_intent::inspect(r, red, None)?;
    if question {
        require(tools::schema::valid_question(args))?;
    } else {
        let group = tools::schema::group_tools().into_iter();
        let mut specs = group.chain(tools::session_control_tools());
        require(specs.any(|t| t.name == tool && tools::schema::matches_schema(&t.schema, args)))?;
    }
    Ok(Some(Operation::Read(vec![])))
}

pub(super) fn format_batch_approval_paths(paths: &[String]) -> String {
    const MAX_VISIBLE_APPROVAL_PATHS: usize = 8;
    const MAX_SUMMARY_BYTES: usize = 420;
    let mut shown = paths.len().min(MAX_VISIBLE_APPROVAL_PATHS);
    loop {
        let mut summary = paths[..shown].join(", ");
        if shown < paths.len() {
            summary.push_str(&format!(" (+{} more)", paths.len() - shown));
        }
        if summary.len() <= MAX_SUMMARY_BYTES || shown == 0 {
            return summary;
        }
        shown -= 1;
    }
}

#[cfg(test)]
mod d84_tests {
    use super::super::{action_intent::ParseCtx, approval::*};
    use super::*;
    use hex_core::{SecretRedactor as Red, ToolRiskClass as Risk};
    use serde_json::Value;
    use w3_work::files::Root;

    impl ParseCtx<'_> {
        pub(in crate::transport::wire::turns::live::native) fn parse(
            &self,
            r: &Value,
            direct: bool,
        ) -> Result<Operation> {
            self.intent(r, direct, &mut Walk::default())
        }
        fn parse_codex(&self, kind: &str, item: &Value, p: &Value) -> Result<Operation> {
            self.codex_checked(kind, item, p, &mut Walk::default())
        }
    }

    impl Operation {
        pub(in crate::transport::wire::turns::live::native) fn parse(
            r: &Value,
            root: &Root,
            red: &Red,
            direct: bool,
            shell: bool,
        ) -> Result<Self> {
            ParseCtx {
                root,
                red,
                linked_roots: &[],
                shell,
                skill: false,
            }
            .parse(r, direct)
        }
    }

    fn parse_acp_read(
        input: &Value,
        locations: &[Value],
        root: &Root,
        direct: bool,
        links: &[agent::live::LinkedNativeRoot],
    ) -> Result<Operation> {
        let ctx = ParseCtx {
            root,
            linked_roots: links,
            red: &Red::new(),
            shell: false,
            skill: false,
        };
        ctx.parse(
            &json!({"toolCall":{"kind":"read","rawInput":input,"locations":locations}}),
            direct,
        )
    }
    use proptest::{
        prelude::*,
        test_runner::{RngSeed, TestRunner},
    };
    use serde_json::json;
    #[test]
    fn v44_agy_envelope_preserves_one_authorized_input() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let mut red = Red::new();
        red.register_canary("secret-marker");
        let meta = json!({"antigravity":{"autoReview":{"mode":"auto","decision":"allow","trigger":{"type":"edit","detail":"safe"}}}});
        let parse = |kind: &str, name: &str, args: Value| json!({"_meta":meta,"toolCall":{"_meta":meta,"kind":kind,"name":name,"toolCallId":"a","sessionUpdate":"tool_call","rawInput":args,"args":args}});
        let op = |r: &Value| Operation::parse(r, &root, &red, true, true);
        for (name, params) in [
            ("group_list_members", json!({})),
            ("group_list_tasks", json!({})),
            ("group_create_task", json!({"title":"Build"})),
            (
                "group_delegate_bot",
                json!({"task_id":"a","target_bot_id":"b","instruction":"Go"}),
            ),
            ("group_update_task", json!({"task_id":"a","rev":1})),
            ("hex_session_rotate", json!({"scope":"single_bot"})),
            ("hex_session_policy_set", json!({"threshold_pct":70})),
        ] {
            let tool = format!("mcp__ade__{name}");
            let mut r = parse("other", &tool, params);
            assert!(matches!(op(&r), Ok(Operation::Read(_))), "{name}");
            r["toolCall"]["args"]["extra"] = json!(true);
            assert!(op(&r).is_err());
            r["toolCall"]["rawInput"]["extra"] = json!(true);
            assert!(op(&r).is_err());
        }
        for name in [
            "mcp__unknown__group_list_tasks",
            concat!("mcp__ade__", "apply_patch"),
            "mcp__ade__group_delete_task",
        ] {
            assert!(op(&parse("other", name, json!({}))).is_err());
        }
        assert!(
            op(&parse(
                "other",
                "mcp__ade__group_create_task",
                json!({"title":"x","linked_rel_paths":["secret-marker"]})
            ))
            .is_err()
        );
        let edit = parse(
            "edit",
            "write_to_file",
            json!({"targetFile":"ok","codeContent":"ok","Classification":"code","Importance":1,"TargetLintErrorIds":["a"]}),
        );
        assert!(matches!(op(&edit),Ok(Operation::DirectWrite(p,_,false)) if p==["ok"]));
        let cmd = parse(
            "execute",
            "run_command",
            json!({"commandLine":"ls","RunPersistent":false,"BypassSandbox":false,"RequestedTerminalID":"term","SandboxAllocationID":""}),
        );
        assert!(op(&cmd).is_ok());
        for (key, v) in [
            ("SandboxAllocationID", json!("id")),
            ("BypassSandbox", json!(true)),
            ("CommandLine", json!("rm x")),
            ("RunPersistent", json!(1)),
        ] {
            let mut r = cmd.clone();
            for k in ["args", "rawInput"] {
                r["toolCall"][k][key] = v.clone();
            }
            assert!(op(&r).is_err());
        }
        for (key, v) in [
            ("targetFile", json!(".hexagon/hooks.json")),
            ("target_file", json!("other")),
            ("ArtifactMetadata", json!({})),
            ("TargetLintErrorIds", json!(["secret-marker"])),
        ] {
            let mut r = edit.clone();
            for k in ["args", "rawInput"] {
                r["toolCall"][k][key] = v.clone();
            }
            assert!(op(&r).is_err());
        }
        for key in ["detail", "extra"] {
            let mut r = edit.clone();
            r["_meta"]["antigravity"]["autoReview"]["trigger"][key] = json!(if key == "detail" {
                "secret-marker"
            } else {
                "extra"
            });
            assert_eq!(op(&r).is_err(), key == "detail");
        }
        TestRunner::new(ProptestConfig {
            cases: 128,
            rng_seed: RngSeed::Fixed(0x4401),
            failure_persistence: None,
            ..Default::default()
        })
        .run(&("[a-z]{1,20}", any::<bool>()), |(suffix, is_cmd)| {
            let mut r = if is_cmd { cmd.clone() } else { edit.clone() };
            r["toolCall"]["args"][if is_cmd { "commandLine" } else { "targetFile" }] =
                json!(format!("different-{suffix}"));
            prop_assert!(op(&r).is_err());
            Ok(())
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    #[test]
    fn inv_perm_03_open_display_closed_physical_signals() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let red = Red::new();
        let mut input =
            json!({"file_path":"ok","content":"hello","ImageOptions":{},"ContentOffset":1});
        let parse = |v: &Value| {
            Operation::parse(
                &json!({"tool_name":"Write","input":v}),
                &root,
                &red,
                true,
                true,
            )
        };
        parse(&input)?;
        let mut command = json!({"item":{"type":"commandExecution","command":"ls .",
            "commandActions":[{"type":"read","command":"ls .","path":"."}]}});
        assert_eq!(
            Operation::parse(&command, &root, &red, true, true)?.risk(),
            Risk::ReadOnlyProbe
        );
        command["item"]["commandActions"][0]["command"] = json!("cat .env");
        assert!(Operation::parse(&command, &root, &red, true, true).is_err());
        let bad = json!({"item":{"type":"commandExecution","command":"ls ."},
            "request":{"params":{"path":"/outside"}}});
        assert!(Operation::parse(&bad, &root, &red, true, true).is_err());
        for key in [
            "BypassSandbox",
            "RunPersistent",
            "IsDaemon",
            "networkApprovalContext",
        ] {
            input[key] = json!(true);
            assert!(parse(&input).is_err());
            input.as_object_mut().ok_or(Error::Invalid)?.remove(key);
        }
        for path in [
            ".git/config",
            ".env.local",
            ".mcp.json",
            ".hexagon/hooks.json",
            "../out",
            "conflict",
        ] {
            input["targetFile"] = json!(path);
            assert!(parse(&input).is_err());
        }
        let mut other = json!({"toolCall":{"kind":"other","rawInput":{}}});
        assert!(Operation::parse(&other, &root, &red, true, true).is_err());
        other["toolCall"]["name"] = json!("FutureTransform");
        assert!(matches!(
            Operation::parse(&other, &root, &red, true, true)?,
            Operation::UnknownMutating(..)
        ));
        let new_tool = json!({"tool_name":"FutureWrite","input":{"path":"ok"}});
        assert!(matches!(
            Operation::parse(&new_tool, &root, &red, true, true)?,
            Operation::UnknownMutating(..)
        ));
        Ok(())
    }

    #[test]
    fn inv_perm_02_03_targets_permissions_and_escapes() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let (_other, other) = fixture()?;
        let m = other.path().metadata()?;
        let linked = agent::live::LinkedNativeRoot {
            root: other.path().into(),
            identity: (m.dev(), m.ino()),
            alias: "shared".into(),
            read_only: true,
        };
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &[linked],
            red: &red,
            skill: true,
            shell: true,
        };
        let read = |path: &Path| {
            ctx.parse(
                &json!({"method":"item/permissions/requestApproval",
            "params":{"permissions":{"fileSystem":{"read":[path]}}}}),
                true,
            )
        };
        read(root.path())?;
        read(other.path())?;
        assert!(read(Path::new("/")).is_err());
        let change = |paths: Vec<Value>| {
            ctx.parse(&json!({"item":{"type":"fileChange","changes":paths}}), true)
        };
        for count in [1, 63, 64, 65] {
            let batch = (0..count)
                .map(|i| json!({"path":format!("p{i}"),"kind":{"type":"add"}}))
                .collect();
            assert_eq!(change(batch).is_ok(), count <= 64);
        }
        for path in [
            other.path().join("write"),
            root.path().join(".env"),
            root.path().join(".git/config"),
        ] {
            assert!(
                change(vec![
                    json!({"path":"ok","kind":{"type":"update","movePath":path}})
                ])
                .is_err()
            );
        }
        let cjk = ".hexagon/skills/绘图/SKILL.md";
        let skill = change(vec![json!({"path":cjk,"kind":{"type":"add"}})])?;
        assert!(matches!(skill, Operation::DirectWrite(paths, _, _) if paths == [cjk]));
        assert!(!root.path().join(".hexagon").exists());
        for cmd in ["git push origin main", "rm -rf output"] {
            let op = ctx.parse(&json!({"tool_name":"Bash","input":{"command":cmd}}), true)?;
            assert!(op.is_push_or_hook() || op.risk() == Risk::DestructiveMutation);
        }
        Ok(())
    }

    fn fixture() -> Result<(tempfile::TempDir, Root)> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().canonicalize()?;
        let scope = crate::memory::WorkspaceScope::resolve(Some(&dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let root = Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen".into(),
            crate::auth::workspace::fingerprint(&dir)?,
            dir.clone(),
        )?;
        Ok((tmp, root))
    }

    #[test]
    fn inv_v46_agy_command_and_read_fields() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let run = |args: Value| {
            let request = json!({"toolCall":{"kind":"execute","name":"run_command","rawInput":args,
                "_meta":{"antigravity":{"autoReview":{"mode":"auto","decision":"allow","trigger":{"type":"command"}}}}}});
            Operation::parse(&request, &root, &Red::new(), true, true)
        };
        for cmd in [
            "sed -i '' '/白石/s/白石/红石/' 路书.txt",
            "sed -E -i '' -e 's/白石//g' -e 's/红+/青/' 路书.txt",
        ] {
            assert!(matches!(
                run(json!({"CommandLine":cmd,"SandboxAllocationID":"","IsDaemon":false})),
                Ok(Operation::DirectCommand(..))
            ));
        }
        for key in [
            "RunPersistent",
            "IsDaemon",
            "BypassSandbox",
            "ArtifactMetadata",
        ] {
            assert!(run(json!({"CommandLine":"pwd",(key):true})).is_err());
        }
        assert!(run(json!({"CommandLine":"pwd","SandboxAllocationID":"x"})).is_err());
        for cmd in [
            "sed -i '' 's/x/y/e' file",
            "sed -i '' 's/x/y/w out' file",
            "sed -i '' 's/x//g' .env",
            "sed -i '' 's/x//g' .envlocal",
            "sed -i '' 's/x//g' /outside",
            "python3 -c 'print(1)'",
            "sed -i '' 's/x/y/W out' file",
            "sed -i '' '/x/r file' file",
            "sed -i '' 's/x/y/;e' file",
            "sed -i '' 's/x/$(pwd)/' file",
            "node -e 'x'",
            "perl -e 'x'",
        ] {
            assert!(run(json!({"CommandLine":cmd})).is_err(), "{cmd}");
        }
        let read = |input: Value| parse_acp_read(&input, &[], &root, true, &[]);
        read(
            json!({"Path":"路书.txt","ContentOffset":0,"Pattern":null,"StartLine":null,
            "EndLine":null,"ByteOffset":null,"ImageOptions":{},"VideoOptions":null}),
        )?;
        for input in [
            json!({"Path":"a","ArtifactMetadata":null}),
            json!({"Path":"a","ImageOptions":{"path":"x"}}),
        ] {
            assert!(read(input).is_err());
        }
        let path = ".hexagon/skills/山泉便签/SKILL.md";
        for raw in [
            format!("./{path}"),
            root.path()
                .join(path)
                .to_string_lossy()
                .replacen("/private/tmp/", "/tmp/", 1),
        ] {
            assert_eq!(
                bound_path(&raw, &root, &[], true, false, true)?.as_deref(),
                Some(path)
            );
        }
        assert!(bound_path(&format!("././{path}"), &root, &[], true, false, true).is_err());
        Ok(())
    }

    #[test]
    fn inv_perm_02_a2_auto_allow_only_on_physical_read_proof() -> Result<()> {
        use hex_core::{SessionPermissionMode as Mode, ToolPermissionVerdict as Verdict};
        let (_tmp, root) = fixture()?;
        std::fs::write(root.path().join("note"), "test")?;
        let red = Red::new();
        let parse = |command: &str, actions: Value| {
            Operation::parse(
                &json!({"item":{"type":"commandExecution","command":command,
                "cwd":root.path(),"commandActions":actions}}),
                &root,
                &red,
                true,
                true,
            )
        };
        for command in [
            "cat note",
            "/bin/zsh -lc 'cat note'",
            "ls .",
            "find . -name note",
            "rg test note",
            "ls && cat note | head",
        ] {
            for actions in [Value::Null, json!([{"type":"read","path":"note"}])] {
                let started = std::time::Instant::now();
                let op = parse(command, actions)?;
                assert!(matches!(op, Operation::Read(_)), "{command}");
                for mode in [Mode::ControlledApproval, Mode::WorkspaceAuto] {
                    assert_eq!(
                        mode.evaluate_tool_risk(op.risk(), op.is_push_or_hook()),
                        Verdict::AutoAllow
                    );
                }
                let elapsed = started.elapsed();
                let _ = std::io::Write::write_fmt(
                    &mut std::io::stderr(),
                    format_args!("A2 read classification {command} {elapsed:?}\n"),
                );
                assert!(elapsed < std::time::Duration::from_millis(1));
            }
        }
        for command in [
            "cat .env",
            "ls /etc",
            "cat note && cat ../outside",
            "cat .git/config",
            "cat .hexagon/hooks.json",
            "git diff -- .env",
        ] {
            assert!(parse(command, json!([{"type":"read","path":"note"}])).is_err());
        }
        for command in [
            "touch note",
            "cat note > out",
            "ls && rm note",
            "find . -delete",
            "cat note | tee out",
        ] {
            assert!(!matches!(
                parse(command, json!([{"type":"read"}])),
                Ok(Operation::Read(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn inv_d57_03_codex_binds_each_inspection_and_cwd() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, symlink};
        let (_main, root) = fixture()?;
        let (_rw, rw) = fixture()?;
        let (_ro, ro) = fixture()?;
        let (_other, other) = fixture()?;
        let link = |dir: &Root, read_only: bool| -> Result<_> {
            let meta = dir.path().metadata()?;
            Ok(agent::live::LinkedNativeRoot {
                root: dir.path().to_owned(),
                identity: (meta.dev(), meta.ino()),
                alias: if read_only { "ro" } else { "rw" }.into(),
                read_only,
            })
        };
        let links = [link(&rw, false)?, link(&ro, true)?];
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &links,
            red: &red,
            skill: false,
            shell: true,
        };
        let parse = |cmd: &str, cwd: &Path, declared: &Path| {
            let item = json!({"command":cmd,"cwd":cwd,
                "commandActions":[{"type":"listFiles","path":declared}]});
            ctx.parse_codex("commandExecution", &item, &item)
        };
        let dot = Path::new(".");
        for dir in [root.path(), rw.path(), ro.path()] {
            std::fs::create_dir(dir.join("src"))?;
            for cmd in [
                "ls",
                "/bin/ls -la",
                "find",
                "rg --files",
                "tree",
                "/usr/bin/stat",
            ] {
                for (base, target) in [(root.path(), dir), (dir, dot)] {
                    let cmd = format!("{cmd} {}", target.display());
                    assert!(
                        matches!(parse(&cmd, base, target), Ok(Operation::Read(_))),
                        "{cmd}"
                    );
                }
            }
            for cmd in ["ls | head", "ls . && find src | head", "tree src; stat src"] {
                assert!(
                    matches!(parse(cmd, dir, dot), Ok(Operation::Read(_))),
                    "{cmd}"
                );
            }
            symlink(other.path(), dir.join("escape"))?;
            std::fs::write(dir.join("data"), "value")?;
            std::fs::hard_link(dir.join("data"), dir.join("hardlink"))?;
            for path in [
                ".env",
                ".git/config",
                ".hexagon/hooks.json",
                "escape/file",
                "../file",
            ] {
                assert!(parse(&format!("cat {path}"), dir, dot).is_err());
                assert!(parse(&format!("echo x > {path}"), dir, dot).is_err());
                assert!(parse("ls", dir, Path::new(path)).is_err());
                assert!(parse("pwd", &dir.join(path), dot).is_err());
            }
            assert!(parse("cat hardlink", dir, dot).is_err());
            assert!(parse("pwd", &dir.join("escape"), dot).is_err());
            assert_eq!(parse("echo ok > out", dir, dot).is_ok(), dir != ro.path());
        }
        let rw_dir = rw.path().display();
        let ro_dir = ro.path().display();
        let read = format!("ls {ro_dir} | head && /bin/ls {rw_dir}");
        assert!(matches!(
            parse(&read, root.path(), dot)?,
            Operation::Read(_)
        ));
        let Operation::Read(paths) = parse("ls src", ro.path(), Path::new("src"))? else {
            return Err(Error::Invalid);
        };
        assert!(paths.iter().any(|p| Path::new(p) == ro.path().join("src")));
        for cmd in [
            format!("cd {rw_dir}"),
            format!("cd {rw_dir} && echo ok > out"),
            format!("echo ok > {rw_dir}/out"),
            format!("ls {ro_dir} && echo ok > {rw_dir}/out"),
        ] {
            assert!(matches!(
                parse(&cmd, root.path(), dot)?,
                Operation::DirectCommand(..)
            ));
        }
        for cmd in [
            format!("cd {ro_dir} && touch x"),
            format!("ls {ro_dir} && touch {ro_dir}/new"),
            format!("ls {rw_dir} | tee {ro_dir}/new"),
            format!("find {ro_dir} -delete"),
            format!("ls > {rw_dir}"),
            format!("tree -o{ro_dir}/out ."),
            format!("ls {}", other.path().display()),
            format!("cd {rw_dir} && echo x > escape/out"),
        ] {
            assert!(parse(&cmd, root.path(), dot).is_err(), "{cmd}");
        }
        assert!(parse("ls", other.path(), dot).is_err());
        assert!(parse("ls", root.path(), other.path()).is_err());
        assert!(parse("ls", root.path(), Path::new("$UNKNOWN")).is_err());
        assert!(parse("tree -oout .", ro.path(), dot).is_err());
        std::fs::write(ro.path().join(".hexignore"), "hidden.txt\n")?;
        assert!(parse("cat hidden.txt", ro.path(), dot).is_err());
        assert!(parse("ls", ro.path(), Path::new("hidden.txt")).is_err());
        assert!(matches!(
            parse("cat hidden.txt", rw.path(), dot)?,
            Operation::Read(_)
        ));
        let item = json!({"command":"touch file","cwd":ro.path()});
        assert!(
            ctx.parse_codex("commandExecution", &item, &json!({"cwd":rw.path()}))
                .is_err()
        );
        TestRunner::new(ProptestConfig {
            cases: 128,
            rng_seed: RngSeed::Fixed(0x451d57),
            failure_persistence: None,
            ..Default::default()
        })
        .run(&("[a-z]{1,12}", 0..4usize), |(leaf, i)| {
            let op = ["ls >", "ls >>", "ls | tee", "stat . && rm"][i];
            let cmd = format!("{op} {ro_dir}/{leaf}");
            prop_assert!(parse(&cmd, root.path(), dot).is_err());
            Ok(())
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    #[test]
    fn v45_linked_paths_and_skill_preflight() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let (_tmp, root) = fixture()?;
        let (_linked, other) = fixture()?;
        let meta = other.path().metadata()?;
        let mut link = agent::live::LinkedNativeRoot {
            root: other.path().to_owned(),
            identity: (meta.dev(), meta.ino()),
            alias: "docs".into(),
            read_only: true,
        };
        let raw = other.path().join("new/file.txt");
        let raw = raw.to_str().ok_or(Error::Invalid)?;
        let links = std::slice::from_ref(&link);
        let loc = json!([{"path":"ok.txt"},{"path":raw}]);
        let input = json!({"SearchDirectory":".","Includes":["*.rs"],"MatchPerLine":true,"AllowMultiline":false,"Excludes":[],"MaxDepth":4,"Type":"file","FullPath":true,"Extensions":["rs"]});
        assert!(
            matches!(parse_acp_read(&input,loc.as_array().ok_or(Error::Invalid)?,&root,true,links)?,Operation::Read(paths) if paths.len()==2)
        );
        assert!(bound_path(raw, &root, links, true, false, false).is_err());
        recheck_direct_command_inner("echo hi > file.txt", None, &root, links)?;
        assert!(
            recheck_direct_command_inner(&format!("echo hi > {raw}"), None, &root, links).is_err()
        );
        link.read_only = false;
        bound_path(raw, &root, std::slice::from_ref(&link), true, false, false)?;
        link.identity.1 += 1;
        assert!(bound_path(raw, &root, &[link], true, false, false).is_err());
        let target = ".hexagon/skills/demo/SKILL.md";
        bound_path(target, &root, &[], true, false, true)?;
        assert!(!root.path().join(".hexagon").exists());
        for bad in [
            ".git/config",
            ".env",
            ".env.local",
            ".hexagon/hooks.json",
            ".hexagon/mcp.json",
        ] {
            assert!(bound_path(bad, &root, &[], true, false, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn v44_direct_command_operands_are_checked() -> Result<()> {
        let (_tmp, root) = fixture()?;
        std::fs::write(root.path().join("README.md"), "initial readme\n")?;
        std::fs::write(root.path().join("multi.txt"), "line 03\nline 17\n")?;
        // Preserve the original ADE requests as privacy negatives, including the inline script.
        for command in [
            "printf 'shell-modified\\n' > README.md && printf 'from-shell\\n' > shell_file.txt && /usr/bin/python3 -c 'p=\"multi.txt\"; s=open(p).read().replace(\"line 03\",\"SHELL_HUNK_A\").replace(\"line 17\",\"SHELL_HUNK_B\"); open(p,\"w\").write(s)'",
            "printf 'shell write\\n' > shell.txt",
        ] {
            assert!(recheck_direct_command(command, None, &root).is_err());
        }
        for command in [
            "printf '%s\\n' shell-modified > README.md",
            "printf '%s\\n' 'shell write' > shell.txt",
        ] {
            recheck_direct_command(command, None, &root)?;
        }
        Ok(())
    }

    #[test]
    fn callback_paths_and_ade_ask_have_exact_scope() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let path = root.path();
        std::fs::create_dir(path.join("real"))?;
        std::fs::write(path.join(".hexignore"), "real/new.txt\n")?;
        std::os::unix::fs::symlink(path.join("real"), path.join("alias"))?;
        assert!(recheck_direct_command("cat alias/new.txt", None, &root).is_err());
        assert!(!tools::mcp_input_allowed(
            &root,
            &json!({"alias/new.txt":"x"})
        ));
        assert!(!tools::mcp_input_allowed(
            &root,
            &json!({"x":["alias/new.txt"]})
        ));
        std::fs::remove_file(path.join("alias"))?;
        std::os::unix::fs::symlink(path.parent().ok_or(Error::Invalid)?, path.join("alias"))?;
        assert!(recheck_direct_command("cat alias/uncreated/leaf", None, &root).is_err());
        let read = json!({"tool_name":"Read","input":{"file_path":"safe.txt","path":"second.txt"}});
        assert!(
            matches!(Operation::parse(&read,&root,&Red::new(),true,true)?,Operation::Read(paths) if paths==["safe.txt","second.txt"])
        );
        let r = json!({"tool_name":"mcp__ade__ask_question","input":{"questions":[{"question_id":"one","header":"test","prompt":"test","options":[{"option_id":"a","label":"A"},{"option_id":"b","label":"B"}]}]}});
        assert!(parse_unbound_session_control_mcp(&r, &Red::new())?.is_some());
        let mut extra = r.clone();
        extra["grantRoot"] = json!("/");
        assert!(parse_unbound_session_control_mcp(&extra, &Red::new()).is_err());
        extra["tool_name"] = json!("mcp__ade__ask_question_more");
        assert!(parse_unbound_session_control_mcp(&extra, &Red::new())?.is_none());
        Ok(())
    }

    #[test]
    fn inv_v410_sec9_01_to_08_multi_skill_reads_are_physically_bound() -> Result<()> {
        use hex_core::{SessionPermissionMode as Mode, ToolPermissionVerdict as Verdict};
        use std::os::unix::fs::{MetadataExt, symlink};
        let (_main, root) = fixture()?;
        let (_other, ro) = fixture()?;
        let meta = ro.path().metadata()?;
        let links = [agent::live::LinkedNativeRoot {
            root: ro.path().to_owned(),
            alias: "docs".into(),
            read_only: true,
            identity: (meta.dev(), meta.ino()),
        }];
        let a = ".hexagon/skills/epicycle-check/SKILL.md";
        let b = ".hexagon/skills/傅里叶频谱校验/SKILL.md";
        for dir in [&root, &ro] {
            for p in [a, b] {
                let file = dir.path().join(p);
                std::fs::create_dir_all(file.parent().ok_or(Error::Invalid)?)?;
                std::fs::write(file, "safe text")?;
            }
        }
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &links,
            red: &red,
            shell: true,
            skill: false,
        };
        let parse = |cmd: &str, actions: Value| {
            ctx.parse(
                &json!({"item":{"type":"commandExecution","command":cmd,"commandActions":actions}}),
                true,
            )
        };
        let read = |cmd: &str, actions| -> Result<Vec<String>> {
            let Operation::Read(paths) = parse(cmd, actions)? else {
                return Err(Error::Invalid);
            };
            assert_eq!(paths.len(), 2, "{cmd}");
            for p in &paths {
                bound_path(p, &root, &links, false, false, false)?;
            }
            Ok(paths)
        };
        for head in [
            "cat",
            "head -n 5",
            "tail -n 2",
            "nl -ba",
            "wc -l",
            "sed -n '1,2p'",
            "rg safe",
            "grep safe",
        ] {
            let cmd = format!("{head} {a} {b}");
            for actions in [
                Value::Null,
                json!([{"type":"unknown","command":cmd}]),
                json!([{"type":"read","command":cmd,"path":a},{"type":"read","command":cmd,"path":b}]),
            ] {
                assert_eq!(read(&cmd, actions)?, [a, b]);
            }
        }
        for cmd in [
            format!("cat {a} && cat {b}"),
            format!("echo demo; cat {a}; printf '%s' next; head {b}"),
            format!("cat {a} {b} | grep safe | head -1"),
            format!("cd {} && cat {a} {b}", root.path().display()),
            format!("cd {} && cat {a} {b}", ro.path().display()),
            format!("cat {a} {}", ro.path().join(b).display()),
        ] {
            read(&cmd, Value::Null)?;
        }
        let cmd = format!("cat {a} {b}");
        assert!(
            parse(
                &cmd,
                json!([{"type":"read","command":cmd,"path":a},
            {"type":"read","command":cmd,"path":"forged"}])
            )
            .is_err()
        );
        assert!(
            parse(
                &format!("cat {a} && cat {b}"),
                json!([
            {"type":"read","command":format!("cat {a}"),"path":a},
            {"type":"read","command":format!("cat {a}"),"path":b}])
            )
            .is_err()
        );
        for bad in [
            format!("cd {} && cat {a}; cat {b}", ro.path().display()),
            format!("cat {a} | wc {b}"),
            format!("rg --files {a} {b}"),
            format!("cat {a} > out"),
            format!("sed -i '1d' {a} {b}"),
            format!("cat {a} && rm {b}"),
            format!("X=y cat {a} {b}"),
            format!("cat {a} && wc"),
            format!("cat {a} ././{b}"),
        ] {
            assert!(parse(&bad, Value::Null).is_err(), "{bad}");
        }
        let mut seed = 0x410903_u64;
        for bad in [
            ".hexagon/hooks.json",
            ".hexagon/skills/demo/README.md",
            "README.md",
            ".env",
            ".git/config",
            ".mcp.json",
            "~/.ssh",
            "/etc/passwd",
            "../",
            "$HOME",
        ] {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mut paths = [a, b, bad];
            paths.rotate_left((seed % 3) as usize);
            for _ in 0..3 {
                let raw = format!("cat {}", paths.join(" "));
                assert!(parse(&raw, Value::Null).is_err(), "{raw} seed={seed}");
                paths.rotate_left(1);
            }
            if bad != "README.md" && bad != "../" {
                for raw in [
                    format!("echo {bad}; {cmd}"),
                    format!("printf '%s' {bad} && {cmd}"),
                    format!("rg -e {bad} {a} {b}"),
                ] {
                    assert!(parse(&raw, Value::Null).is_err(), "{raw}");
                }
            }
        }
        let op = parse(&cmd, Value::Null)?;
        let write = json!({"item":{"type":"fileChange","changes":[
            {"path":a,"kind":{"type":"update"}},{"path":b,"kind":{"type":"update"}}]}});
        for mode in [
            Mode::ReadOnlyPlan,
            Mode::ControlledApproval,
            Mode::WorkspaceAuto,
        ] {
            assert!(mode.evaluate_tool_risk(op.risk(), false) == Verdict::AutoAllow);
            let allow_skill = mode != Mode::ReadOnlyPlan;
            let writer = ParseCtx {
                skill: allow_skill,
                ..ctx
            };
            let result = writer.parse(&write, true);
            if allow_skill {
                let Operation::DirectWrite(paths, _, _) = result? else {
                    return Err(Error::Invalid);
                };
                assert_eq!(paths, [a, b]);
                assert_eq!(
                    write_review(&paths, true, true, false, false, false),
                    (true, None)
                );
            } else {
                assert!(result.is_err());
            }
        }
        let file = root.path().join(b);
        std::fs::write(root.path().join(".hexignore"), "傅里叶频谱校验/\n")?;
        assert!(parse(&cmd, Value::Null).is_err());
        std::fs::remove_file(root.path().join(".hexignore"))?;
        std::fs::remove_file(&file)?;
        symlink(root.path().join(a), &file)?;
        assert!(parse(&cmd, Value::Null).is_err());
        std::fs::remove_file(&file)?;
        std::fs::write(root.path().join("ordinary"), "independent file")?;
        std::fs::hard_link(root.path().join("ordinary"), &file)?;
        assert!(parse(&cmd, Value::Null).is_err());
        assert!(validate_read_path(a, &root, false).is_ok());
        Ok(())
    }

    #[test]
    fn inv_df1_02_read_only_skill_paths() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let path = ".hexagon/skills/demo/SKILL.md";
        let file = root.path().join(path);
        std::fs::create_dir_all(root.path().join(".hexagon/skills/demo"))?;
        std::fs::write(&file, "safe text")?;
        let parse = |r: Value, direct| Operation::parse(&r, &root, &Red::new(), direct, true);
        let read = |p: &str| json!({"tool_name":"Read","input":{"file_path":p}});
        let codex = |cmd: &str, p: &str| json!({"item":{"type":"commandExecution","command":cmd,"commandActions":[{"type":"read","path":p}]}});
        let check = |request: Value, direct| -> Result<()> {
            let Operation::Read(paths) = parse(request, direct)? else {
                return Err(Error::Invalid);
            };
            assert_eq!(paths, [path]);
            recheck_read_paths(&paths, &root)
        };
        for direct in [true, false] {
            check(read(path), direct)?;
            check(
                json!({"toolCall":{"kind":"read","rawInput":{"path":path}}}),
                direct,
            )?;
            check(
                json!({"tool_name":"Read","input":{"file_path":path,"path":file}}),
                direct,
            )?;
            for blocked in [
                ".hexagon/hooks.json",
                ".hexagon/v2/main.sqlite",
                "~/.hexagon/skills/demo/SKILL.md",
                ".hexagon/skills/../SKILL.md",
                ".hexagon/skills/demo/README.md",
                ".hexagon/skills/a.b/SKILL.md",
            ] {
                assert!(parse(read(blocked), direct).is_err(), "{blocked}");
            }
            for key in [
                "file_path",
                "path",
                if direct { "file" } else { "Path" },
                if direct { "directory" } else { "FilePath" },
            ] {
                check(json!({"tool_name":"Read","input":{(key):path}}), direct)?;
                let other = if key == "file_path" {
                    "path"
                } else {
                    "file_path"
                };
                for value in [json!("other.txt"), json!(".hexagon/hooks.json"), json!(42)] {
                    assert!(
                        parse(
                            json!({"tool_name":"Read","input":{(other):path,(key):value}}),
                            direct
                        )
                        .is_err()
                    );
                }
            }
            assert!(
                parse(
                    json!({"tool_name":"Write","input":{"file_path":path,"content":"bad"}}),
                    direct
                )
                .is_err()
            );
        }
        for cmd in ["cat", "head", "tail", "wc", "nl"] {
            check(codex(&format!("{cmd} {path}"), path), true)?;
        }
        for cmd in [
            format!("cat {path} > out"),
            format!("cat {path} | tee out"),
            format!("sh {path}"),
            format!("cat {path} | sh"),
        ] {
            assert!(parse(codex(&cmd, path), true).is_err(), "{cmd}");
        }
        let cmd = format!("cat {path}");
        assert!(parse(codex(&cmd, "other.txt"), true).is_err());
        assert!(parse(codex("cat ordinary", path), true).is_err());
        for params in [
            json!({"grantRoot":root.path()}),
            json!({"approvalId":"sub","command":"cat ordinary","commandActions":[{"type":"read","path":path}]}),
            json!({"cwd":".hexagon"}),
            json!({"commandActions":[{"type":"read","path":"other.txt"}]}),
        ] {
            let mut request = codex(&cmd, path);
            request["request"] = json!({"params":params});
            assert!(parse(request, true).is_err());
        }
        for request in [
            json!({"tool_name":"Bash","input":{"command":"pwd","cmd":format!("sh {path}")}}),
            json!({"toolCall":{"kind":"execute","rawInput":{"command":cmd}}}),
            json!({"toolCall":{"kind":"edit","rawInput":{"path":path,"content":"bad"}}}),
            json!({"item":{"type":"fileChange","changes":[{"path":path,"kind":{"type":"add"}}]}}),
        ] {
            assert!(parse(request, true).is_err());
        }
        assert!(recheck_direct_paths(&[path.into()], &root, root.path(), &[], true).is_err());
        assert!(
            recheck_direct_command(&format!("cat >{path} <<'EOF'\na\nEOF"), None, &root).is_err()
        );
        assert!(recheck_direct_command(&format!("echo x > {path}"), None, &root).is_err());
        assert!(tools::fs_tools::read_file_at_root(&root, &json!({"rel_path":path}), &[]).is_ok());
        std::fs::write(root.path().join(".hexignore"), "skills/")?;
        assert!(parse(read(path), true).is_err());
        assert!(recheck_read_paths(&[path.into()], &root).is_err());
        std::fs::remove_file(root.path().join(".hexignore"))?;
        std::fs::hard_link(&file, root.path().join("other"))?;
        assert!(parse(read(path), true).is_err());
        assert!(validate_read_path(path, &root, false).is_err());
        std::fs::remove_file(&file)?;
        std::os::unix::fs::symlink("/private/tmp", &file)?;
        assert!(parse(read(path), true).is_err());
        assert!(recheck_read_paths(&[path.into()], &root).is_err());
        Ok(())
    }

    #[test]
    fn inv_df1_04_batch_approval_summary_lists_multiple_paths() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let changes = json!([{"path":"old.rs","kind":{"type":"update","move_path":"new.rs"}},
            {"path":"public/页面.js","kind":{"type":"add"}},{"path":"new.rs","kind":{"type":"delete"}}]);
        let req = json!({"item":{"type":"fileChange","changes":changes}});
        let Operation::DirectWrite(paths, summary, true) =
            Operation::parse(&req, &root, &Red::new(), true, true)?
        else {
            return Err(Error::Invalid);
        };
        assert_eq!(paths, ["old.rs", "new.rs", "public/页面.js"]);
        assert_eq!(summary, "old.rs, new.rs, public/页面.js");
        Ok(())
    }

    #[test]
    fn conflicting_read_aliases_and_hidden_writes_are_denied() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let parse = |req: Value, direct| Operation::parse(&req, &root, &Red::new(), direct, true);
        assert!(
            parse(
                json!({"tool_name":"Read","input":{"path":"one","FilePath":"two"}}),
                false
            )
            .is_err()
        );
        for direct in [true, false] {
            let req = json!({"tool_name":"Write","input":{"file_path":"safe.txt","path":".hexagon/hooks.json","content":"bad"}});
            assert!(parse(req, direct).is_err());
        }
        let req = json!({"item":{"type":"commandExecution","command":"cat first.txt second.txt","commandActions":[{"type":"read","path":"third.txt"}]}});
        assert!(matches!(parse(req, true), Err(Error::Stale)));
        Ok(())
    }

    #[test]
    fn inv_df1_07_complete_batch_targets() -> Result<()> {
        let (_tmp, root) = fixture()?;
        for count in [2, 8, 12] {
            let paths: Vec<_> = (0..count).map(|i| format!("public/页面{i}.js")).collect();
            let mut changes: Vec<_> = paths
                .iter()
                .map(|p| json!({"path":p,"kind":{"type":"add"}}))
                .collect();
            changes.push(changes[0].clone());
            let req = json!({"item":{"type":"fileChange","changes":changes}});
            let Operation::DirectWrite(actual, sum, _) =
                Operation::parse(&req, &root, &Red::new(), true, true)?
            else {
                return Err(Error::Invalid);
            };
            assert_eq!(actual, paths);
            assert_eq!(
                sum,
                paths[..count.min(8)].join(", ") + if count > 8 { " (+4 more)" } else { "" }
            );
        }
        let long = format_batch_approval_paths(&["文".repeat(80), "字".repeat(80)]);
        assert_eq!(long, format!("{} (+1 more)", "文".repeat(80)));
        Ok(())
    }

    #[test]
    fn r2_writes_require_one_consistent_target_or_two_move_endpoints() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let parse = |call: Value, direct| {
            Operation::parse(&json!({"toolCall":call}), &root, &Red::new(), direct, true)
        };
        for direct in [true, false] {
            let edit = json!({"kind":"edit","rawInput":{"path":"a.txt","Content":"ok"},"locations":[{"path":"a.txt"}]});
            assert!(parse(edit.clone(), direct).is_ok());
            for extra in [
                json!({"locations":[{"path":"a.txt","Path":"../b"}]}),
                json!({"content":[{"type":"diff","path":"b.txt"}]}),
                json!({"rawInput":{"Path":"a.txt","Content":"ok","Edits":[{"to":"../b"}]}}),
                json!({"rawInput":{"Path":"a.txt","Content":"ok","paths":["../b"]}}),
            ] {
                let mut conflict = edit.clone();
                for (key, value) in extra.as_object().ok_or(Error::Invalid)? {
                    conflict[key] = value.clone();
                }
                assert!(parse(conflict, direct).is_err(), "{extra}");
            }
            for bad in ["b.txt", "../out", ".env"] {
                let mut conflict = edit.clone();
                conflict["rawInput"]["FilePath"] = json!(bad);
                assert!(parse(conflict, direct).is_err());
                for locations in [
                    json!([{"path":bad}]),
                    json!([{"path":"a.txt"},{"path":bad}]),
                    json!([{}]),
                ] {
                    let mut extra = edit.clone();
                    extra["locations"] = locations;
                    assert!(parse(extra, direct).is_err());
                }
            }
        }
        let mv = json!({"kind":"move","rawInput":{"source":"a.txt","destination":"b.txt"},"locations":[{"path":"a.txt"},{"path":"b.txt"}]});
        assert!(
            matches!(parse(mv.clone(),true)?,Operation::DirectWrite(paths,summary,false) if paths==["a.txt","b.txt"] && summary=="move a.txt -> b.txt")
        );
        assert!(parse(mv.clone(), false).is_err());
        let mut nested = mv.clone();
        nested["content"] = json!([{"type":"diff","path":"third.txt"}]);
        assert!(parse(nested, true).is_err());
        for loc in [
            json!([{"path":"x.txt"},{"path":"b.txt"}]),
            json!([{"path":"a.txt"},{"path":"x.txt"}]),
            json!([{"path":"a.txt"},{"path":"b.txt"},{"path":"x.txt"}]),
        ] {
            let mut extra = mv.clone();
            extra["locations"] = loc;
            assert!(parse(extra, true).is_err());
        }
        assert!(
            parse(
                json!({"kind":"delete","rawInput":{"path":"a.txt","file_path":"b.txt"}}),
                true
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn r3_acp_target_shape_must_be_exhaustive_before_approval() -> Result<()> {
        let (_tmp, root) = fixture()?;
        for direct in [false, true] {
            let parse = |tc: Value| {
                Operation::parse(&json!({"toolCall":tc}), &root, &Red::new(), direct, true)
            };
            for kind in ["read", "search"] {
                assert!(
                    parse(json!({"kind":kind,"rawInput":null,"locations":[{"path":"ok.txt"}]}))
                        .is_ok()
                );
                for input in [
                    json!({"kind":kind,"rawInput":null,"locations":[{"path":"ok.txt"}],"content":[{"type":"diff","path":"../b"}]}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt","paths":["../b"]}}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt","path":"b.txt"}}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt"},"path":"b.txt"}),
                    json!({"kind":kind,"rawInput":{"filePath":"ok.txt"},"locations":[{"path":"b.txt"}]}),
                ] {
                    assert!(parse(input.clone()).is_err(), "{input} direct={direct}");
                }
            }
            for input in [
                json!({"kind":"execute","rawInput":{"cmd":"pwd","cwd":".","path":"../outside"}}),
                json!({"kind":"execute","rawInput":{"cmd":"pwd","cwd":"."},"content":[{"type":"diff","path":"another"}]}),
                json!({"kind":"execute","rawInput":{"CommandLine":"pwd","Cwd":".","paths":["a"]}}),
            ] {
                assert!(parse(input.clone()).is_err(), "{input} direct={direct}");
            }
        }
        Ok(())
    }

    #[test]
    fn v45_quoted_pipeline_format_does_not_grant_arbitrary_escape() -> Result<()> {
        let (_tmp, root) = fixture()?;
        for literal in [r"alpha\nbeta", "x", "slow", "bad", "noroute", "cancel-me"] {
            let sink = if literal == "x" { "cat" } else { "head -n 1" };
            let old = format!(r"printf '{literal}\n' | {sink}");
            assert!(recheck_direct_command(&old, None, &root).is_err());
            let words = literal.replace(r"\n", " ");
            recheck_direct_command(&format!(r"printf '%s\n' {words} | {sink}"), None, &root)?;
        }
        Ok(())
    }

    #[test]
    fn inv_perm_03_multiline_printf() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let var_a = "/bin/zsh -lc \"set -C\nprintf '\\\"'%s\\\\n'\\\"' D63_APPROVED_OK > d63_verified_a.txt && od -An -tx1 d63_verified_a.txt\"";
        let var_b = "/bin/zsh -lc 'set -C\nprintf '\"'\"'%s\\n'\"'\"' D63_APPROVED_OK > d63_verified.txt && od -An -tx1 d63_verified.txt'";

        let compound = r#"cat > i7.html <<'EOF'
<!DOCTYPE html>
<html><svg></svg></html>
EOF
printf 'bytes=%s\n' "$(wc -c < i7.html)" && test -s i7.html"#;
        recheck_direct_command(compound, None, &root)?;
        for cmd in [var_a, var_b] {
            let request = json!({"item":{"id":"va","type":"commandExecution","command":cmd,"cwd":root.path()},
                "request":{"params":{"itemId":"va","command":cmd,"cwd":root.path(),"additionalPermissions":{}}}});
            assert_eq!(
                Operation::parse(&request, &root, &Red::new(), true, true)?.risk(),
                Risk::CommandExec
            );
            assert!(
                recheck_direct_command(cmd, None, &root).is_ok(),
                "{:?}",
                unwrap_heredoc(cmd)
            );
        }
        Ok(())
    }

    #[test]
    fn v43_direct_literals_do_not_exempt_file_operands() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            red: &red,
            shell: true,
            linked_roots: &[],
            skill: false,
        };
        let parse = |cmd: &str| {
            let item = json!({"command":cmd,"cwd":root.path()});
            ctx.parse_codex("commandExecution", &item, &item)
        };
        for cmd in [
            r"printf '%s\n' done > out.txt",
            r"printf 'bytes=%s\n' 8",
            r"printf '%s\n' a > one && printf '%s\n' 'line 01' two > two",
            "sed -i '' 's/foo//g' README.md",
        ] {
            assert_eq!(parse(cmd)?.risk(), Risk::CommandExec, "{cmd}");
        }
        std::fs::write(root.path().join("index.html"), "test")?;
        assert_eq!(
            parse("rg -q 'http://www.w3.org/2000/svg' index.html")?.risk(),
            Risk::ReadOnlyProbe
        );
        for cmd in [
            r"cat '%s\n'",
            r"printf '%s\n' ok > '%s\n'",
            r"printf '%s\n' ok && cat '%s\n'",
            r"printf '%s\n' a > one && printf '%s\n' b > '%s\n'",
            r"printf '%s\n' a > one && printf '%s\n' b > .env",
            r"printf '%s\n' a && printf '%b\n' b",
            r"printf '%s\n' a && printf '%s\033' b",
            r"printf '%s\n' ok > .hexagon/skills/a",
            "sed -f 's/foo//g' README.md",
            "sed -i '' 's/foo//ge' README.md",
            "sed -i '' 's/foo//w .env' README.md",
            "sed -i '' 's/foo//g' .git/config",
            "rg -f 'http://example.org/a' index.html",
            "rg -q 'http://example.org/a' .env",
            "rg -q foo 'http://example.org/a'",
            "rg -q 'http://example.org/a' --file 'http://example.org/a'",
        ] {
            assert!(parse(cmd).is_err(), "{cmd}");
        }
        Ok(())
    }

    #[test]
    fn v43_acp_validates_all_locations_and_nested_fields() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let parse = |tc: Value| {
            Operation::parse(
                &json!({"toolCall":tc,"_meta":{}}),
                &root,
                &Red::new(),
                true,
                true,
            )
        };
        let mut batch = json!({"kind":"edit","locations":[],"content":[],"rawInput":null});
        for (name, raw) in [
            ("write_file", json!({"file_path":"a.txt","content":"ok"})),
            (
                "write_to_file",
                json!({"TargetFile":"a.txt","CodeContent":"ok","Append":false,"EmptyFile":false}),
            ),
            (
                "replace_file_content",
                json!({"AbsolutePath":"a.txt","TargetContent":"a","ReplacementContent":"b","StartLine":1,"EndLine":2,"AllowMultiple":false}),
            ),
            (
                "multi_replace_file_content",
                json!({"TargetFile":"a.txt","ReplacementChunks":[{"TargetContent":"a","ReplacementContent":"b"}]}),
            ),
        ] {
            let input = json!({"kind":"edit","title":name,"rawInput":raw,"locations":[{"path":"a.txt","line":null}],"_meta":{"toolName":name}});
            assert!(
                matches!(parse(input),Ok(Operation::DirectWrite(paths,_,false)) if paths==["a.txt"])
            );
        }
        let mut red = Red::new();
        red.register_canary("fixture-marker");
        let text = json!({"toolCall":{"kind":"edit","rawInput":{"TargetFile":"a.txt"},"content":[{"type":"content","content":{"type":"text","text":"fixture-marker"}}]}});
        assert!(Operation::parse(&text, &root, &red, true, true).is_err());
        for i in 0..8 {
            let p = format!("file-{i}.txt");
            batch["locations"]
                .as_array_mut()
                .ok_or(Error::Invalid)?
                .push(json!({"path":p,"line":null}));
            batch["content"]
                .as_array_mut()
                .ok_or(Error::Invalid)?
                .push(json!({"type":"diff","path":p,"newText":"ok"}));
        }
        let Operation::DirectWrite(paths, summary, false) = parse(batch.clone())? else {
            return Err(Error::Invalid);
        };
        assert_eq!(paths.len(), 8);
        assert_eq!(summary, paths.join(", "));
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 128,
            rng_seed: RngSeed::Fixed(0x4303),
            failure_persistence: None,
            ..Default::default()
        });
        runner
            .run(
                &(
                    0..8usize,
                    any::<bool>(),
                    prop::sample::select(vec![
                        "../out",
                        ".hexagon/skills/a/SKILL.md",
                        ".git/config",
                        "/tmp/out",
                        ".env",
                    ]),
                ),
                |(i, loc, bad)| {
                    let mut v = batch.clone();
                    v[if loc { "locations" } else { "content" }][i]["path"] = json!(bad);
                    prop_assert!(parse(v).is_err());
                    Ok(())
                },
            )
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let cmd = json!({"kind":"execute","rawInput":{"CommandLine":"ls -la","Cwd":".","WaitMsBeforeAsync":50,"NotificationTimeoutSeconds":1,"timeout_ms":5000,"SafeToAutoRun":true,"IsDaemon":false,"Blocking":true,"toolSummary":"list","description":"list","Description":"list"}});
        assert!(parse(cmd.clone()).is_ok());
        for key in [
            "env",
            "Env",
            "grantRoot",
            "additionalPermissions",
            "Path",
            "networkApprovalContext",
        ] {
            let mut v = cmd.clone();
            v["rawInput"][key] = json!({"k":"v"});
            assert!(parse(v).is_err());
            let mut v = json!({"kind":"edit","rawInput":{"TargetFile":"a.txt","ReplacementChunks":[{"TargetContent":"a","ReplacementContent":"b"}]}});
            v["rawInput"]["ReplacementChunks"][0][key] = json!("x");
            assert!(parse(v.clone()).is_err());
            v["rawInput"]["ReplacementChunks"][0]["type"] = json!("content");
            assert!(parse(v).is_err());
        }
        assert!(parse(json!({"kind":"read","rawInput":{"AbsolutePath":"ok.txt","StartLine":1,"EndLine":3,"ByteOffset":0,"Query":"x","Pattern":"x"}})).is_ok());
        Ok(())
    }

    #[test]
    fn d84_acp_every_path_must_be_authorized() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let dir = root.path();
        std::os::unix::fs::symlink("/private/tmp", dir.join("escape"))?;
        std::fs::write(dir.join(".hexignore"), "private/**\n")?;
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 256,
            rng_seed: RngSeed::Fixed(0x000d_8402),
            failure_persistence: None,
            ..Default::default()
        });
        let inputs = (
            prop::sample::select(vec!["read", "search"]),
            prop::sample::select(vec![
                "filePath",
                "DirectoryPath",
                "SearchPath",
                "SearchDirectory",
                "TargetFile",
                "AbsolutePath",
            ]),
            prop::sample::select(vec!["..", ".git", "private", "escape", "bad\nsegment"]),
            "[a-z]{1,8}",
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        );
        runner.run(&inputs, |(kind,key,bad,name,direct,alias,in_location)| {
            let prefix = if alias { dir.to_string_lossy().replacen("/private/tmp/", "/tmp/",1) } else { dir.display().to_string() };
            let ok = format!("{prefix}/{name}.rs");
            let denied = format!("{prefix}/{bad}/{name}.rs");
            let mut request = json!({"toolCall":{"kind":kind,"rawInput":{(key):ok},"locations":[{"path":ok}]}});
            let parse = |v:&Value| Operation::parse(v,&root,&Red::new(),direct,false);
            prop_assert!(matches!(parse(&request),Ok(Operation::Read(_))));
            if in_location {
                request["toolCall"]["locations"] = json!([{"path":ok},{"path":denied}]);
            } else {
                request["toolCall"]["rawInput"][key] = json!(denied);
            }
            prop_assert!(parse(&request).is_err());
            let mut extra=json!({"toolCall":{"kind":kind,"rawInput":{(key):ok}}});
            if in_location {extra["toolCall"]["content"]=json!([{"type":"diff","path":denied}]);}
            else {extra["toolCall"]["rawInput"]["paths"]=json!([denied]);}
            prop_assert!(parse(&extra).is_err());
            let mut write=json!({"toolCall":{"kind":"edit","rawInput":{"Path":"safe.txt","Content":"ok"},"locations":[{"path":"safe.txt"}]}});
            prop_assert!(parse(&write).is_ok());
            if in_location {write["toolCall"]["locations"][0]["path"]=json!(denied);}
            else {write["toolCall"]["rawInput"]["path"]=json!(denied);}
            prop_assert!(parse(&write).is_err());
            Ok(())
        }).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    fn unknown_in_pair(
        test: impl FnOnce(&Path, &Path, &dyn Fn(&str) -> Result<Operation>) -> Result<()>,
    ) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let (_one, root) = fixture()?;
        let (_two, other) = fixture()?;
        let meta = other.path().metadata()?;
        let links = [agent::live::LinkedNativeRoot {
            root: other.path().into(),
            alias: "atlas".into(),
            read_only: true,
            identity: (meta.dev(), meta.ino()),
        }];
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &links,
            red: &Red::new(),
            shell: true,
            skill: false,
        };
        test(root.path(), other.path(), &|cmd| {
            let item = json!({"command":cmd,"cwd":root.path(),"commandActions":[{"type":"unknown","command":cmd}]});
            ctx.parse_codex("commandExecution", &item, &item)
        })
    }

    #[test]
    fn inv_v418_sec1_04_to_07_sec2_01_commands() -> Result<()> {
        let (_temp, root) = fixture()?;
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &[],
            red: &Red::new(),
            shell: true,
            skill: false,
        };
        let parse = |cmd: &str, a: &str, b: &str| {
            let item = json!({"command":cmd,"cwd":root.path(),"commandActions":[{"type":"unknown","command":a},{"type":"unknown","command":b}]});
            ctx.parse_codex("commandExecution", &item, &item)
        };
        let safe = |cmd: &str| {
            tools::is_safe_workspace_shell_for_bucket(
                &root,
                None,
                true,
                &[],
                hex_core::SessionPermissionMode::WorkspaceAuto,
                cmd,
                None,
                Risk::CommandExec,
                false,
                false,
            )
        };
        assert!(
            std::process::Command::new("/usr/bin/git")
                .args(["init", "-q"])
                .current_dir(root.path())
                .status()?
                .success()
        );
        std::fs::write(root.path().join("out.txt"), "prior")?;
        let last = "git status";
        let mut seed = 0x41801_u32;
        for _ in 0..32 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let q = if seed & 1 == 0 { "'" } else { "\"" };
            let sep = if seed & 2 == 0 { ";" } else { "\n" };
            let first = format!("git commit -m {q}feat{sep} drag {seed}{q}");
            let cmd = format!("{first} && {last}");
            let result = parse(&cmd, &first, last);
            assert!(result.is_ok(), "{cmd} {:?}", result.err());
            assert!(safe(&first), "{first}");
            assert!(parse(&cmd, &format!("{first}{sep}"), last).is_err());
            assert!(parse(&format!("{first}{sep}{last}"), &first, last).is_err());
        }
        let sink = "cat <<'EOF' > out.txt";
        let check = "wc -l out.txt";
        for op in [
            ";",
            "||",
            "|",
            "&",
            "&&\n",
            "; true &&",
            "&& wc -l out.txt &&",
        ] {
            let cmd = format!("{sink} {op} {check}\nhello\nEOF");
            assert!(parse(&cmd, sink, check).is_err(), "{cmd}");
        }
        let trailing = format!("{sink}\nhello\nEOF\n{check}");
        assert!(parse(&trailing, sink, check).is_err());
        let sink = "cat <<'EOF' > app.js";
        let check = "node --check app.js";
        let cmd = format!("{sink} && {check}\nlet a = 1;\nEOF");
        assert!(parse(&cmd, sink, check).is_ok(), "{cmd}");
        for bad in [
            "node app.js",
            "node --check other.js",
            "node --check .env",
            "node --check app.js -e hi",
        ] {
            assert!(parse(&cmd, sink, bad).is_err());
            assert!(parse(&cmd.replace(check, bad), sink, bad).is_err());
        }
        for first in ["printf ok > out.txt", "cat <<'EOF' > out.txt"] {
            let suffix = if first.starts_with("cat") {
                "\nhello\nEOF"
            } else {
                ""
            };
            let cmd = format!("{first} && wc -l out.txt{suffix}");
            assert!(parse(&cmd, first, "wc -l out.txt").is_ok(), "{cmd}");
            for bad in [
                "cat .env",
                "printf $(pwd)",
                "printf `pwd`",
                "echo '",
                "cat <<EOF > out.txt",
                "printf ok >> out.txt",
            ] {
                assert!(parse(&cmd, bad, "wc -l out.txt").is_err(), "{bad}");
            }
            for path in [".git/config", "../out", ".env"] {
                assert!(
                    parse(
                        &cmd.replace("out.txt", path),
                        &first.replace("out.txt", path),
                        &format!("wc -l {path}")
                    )
                    .is_err()
                );
            }
        }
        for cmd in [
            "git commit --no-verify",
            "git commit -n",
            "git commit -an",
            "git commit -m -- -n",
            "git commit --no-ver",
            "npx playwright",
            "npx --version",
            "npx --offline playwright --version",
            "npx --no-install vitest",
            "npx vitest",
        ] {
            assert!(!safe(cmd), "{cmd}");
        }
        Ok(())
    }

    #[test]
    fn inv_v415_sec1_04_05_bucket_probes() -> Result<()> {
        let (_temp, root) = fixture()?;
        let safe = |cmd| {
            tools::is_safe_workspace_shell_for_bucket(
                &root,
                None,
                true,
                &[],
                hex_core::SessionPermissionMode::WorkspaceAuto,
                cmd,
                None,
                Risk::CommandExec,
                false,
                false,
            )
        };
        for cmd in [
            "node --version",
            "python3.12 -V",
            "node --test --test-reporter=spec",
            "git -c core.quotepath=false log -n 5",
            "git -c color.ui=false log --oneline -5",
            "git -c color.ui=false log --max-count=3",
        ] {
            assert!(safe(cmd), "{cmd}");
        }
        for cmd in [
            "python3 -v",
            "swift -v",
            "perl -V",
            "X=x node --version",
            "node --version extra",
            "node --version > out",
            "node --require x",
            "node --loader=x a",
            "node --import x",
            "npx -y pkg",
            "git --no-pager log --output=x",
            "git show HEAD",
            "git -c color.ui=false log -p -1",
            "git show --stat deadbeef",
            "git show --ext-diff",
            "git branch topic",
        ] {
            assert!(!safe(cmd), "{cmd}");
        }
        Ok(())
    }

    #[test]
    fn fix15_grep_gitfiles() -> Result<()> {
        unknown_in_pair(|a, _, parse| {
            for dir in [a.to_owned(), a.join("module")] {
                let git = dir.join(".git");
                std::fs::create_dir_all(&git)?;
                for flag in ["-r", "-R"] {
                    let cmd = format!("grep {flag} --exclude-dir=.git gitdir .");
                    assert!(matches!(parse(&cmd), Ok(Operation::Read(_))));
                    std::fs::remove_dir(&git)?;
                    std::fs::write(&git, "gitdir: /private/mock")?;
                    assert!(parse(&cmd).is_err(), "{cmd}");
                    std::fs::remove_file(&git)?;
                    std::fs::create_dir(&git)?;
                }
            }
            Ok(())
        })
    }

    #[test]
    fn inv_v415_sec3_01_to_08_read_only_commands() -> Result<()> {
        unknown_in_pair(|a, _, parse| {
            let git = |args: &[&str]| -> Result<()> {
                let status = std::process::Command::new("/usr/bin/git")
                    .env_clear()
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .current_dir(a)
                    .args([
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=fixture@example.invalid",
                    ])
                    .args(args)
                    .status()?;
                assert!(status.success());
                Ok(())
            };
            git(&["init", "-q"])?;
            std::fs::write(a.join(".env.example"), "private")?;
            std::fs::write(a.join("note"), "text")?;
            git(&["add", "-f", ".env.example", "note"])?;
            git(&["commit", "-qm", "baseline"])?;
            std::fs::remove_file(a.join(".env.example"))?;
            let read = |cmd: &str| matches!(parse(cmd), Ok(Operation::Read(_)));
            for cmd in [
                "git status -sb",
                "git --no-pager log --oneline -5",
                "git diff -- note",
                "git show --stat HEAD",
                "git show --no-patch HEAD",
                "git rev-parse --short HEAD",
                "git branch --show-current",
                "rg word",
                "rg --color=never --files",
                "rg -g '*.js' -A 2 word .",
                "rg -g '!.git/**' word .",
                "cat note | rg word",
                "grep -rn --exclude-dir=.git word .",
                "grep -R --exclude-dir=.git word .",
                "find . -mindepth 1 -name .git -prune -o -print",
            ] {
                assert!(read(cmd), "{cmd}");
            }
            let mut runner = TestRunner::new(ProptestConfig {
                cases: 64,
                rng_seed: RngSeed::Fixed(0x41615),
                failure_persistence: None,
                ..Default::default()
            });
            runner
                .run(
                    &(any::<bool>(), any::<bool>(), 1..100u8),
                    |(pager, first, n)| {
                        let prefix = if pager { "git --no-pager" } else { "git" };
                        let args = if first {
                            format!("-p -{n}")
                        } else {
                            format!("-{n} -p")
                        };
                        let cmd = format!("{prefix} log {args}");
                        prop_assert!(parse(&cmd).is_err());
                        Ok(())
                    },
                )
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            for cmd in [
                "git show HEAD",
                "git show --oneline HEAD",
                "git diff",
                "git diff -- .",
                "git log -p -1",
                "git show --no-patch deadbeef",
                "git diff HEAD",
                "git -c color.ui=false log",
                "git diff --output=x",
                "git show HEAD:.env",
                "git log --ext-diff",
                "git branch new",
                "git diff -- .env",
                "rg --files -g '*.env'",
                "rg --files -g '*.pem'",
                "rg --hidden word",
                "rg -L word",
                "rg -u word",
                "rg --pre cat word",
                "grep -r word .",
                "grep -r -e --exclude-dir=.git .",
                "find . -mindepth 2 -name .git -prune -o -print",
            ] {
                assert!(!read(cmd), "{cmd}");
            }
            std::fs::write(a.join(".env"), "private")?;
            for cmd in ["rg word", "grep -rn --exclude-dir=.git word ."] {
                assert!(parse(cmd).is_err(), "{cmd}");
            }
            Ok(())
        })
    }

    #[test]
    fn inv_v417_sec1_03_real_rg_selection() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            for root in [a, b] {
                let dir = root.join("tree");
                std::fs::create_dir(&dir)?;
                std::fs::write(dir.join("visible.rs"), "R1_visible\n")?;
                for name in [".gitignore", ".DS_Store"] {
                    let path = dir.join(name);
                    std::fs::write(&path, "# R1_private\n")?;
                    for (opts, hidden) in [
                        ("", false),
                        ("-g *.rs", false),
                        ("--glob=*.rs", false),
                        ("-g !.git/**", false),
                        ("-g *", true),
                        ("--glob .*", true),
                        ("--hidden", true),
                        ("--iglob .*", true),
                        ("--iglob=.*", true),
                    ]
                    .into_iter()
                    .map(|(s, v)| (s.to_owned(), v))
                    .chain([
                        (format!("-g *{name}"), true),
                        (format!("--glob *{name}"), true),
                        (format!("--glob=*{name}"), true),
                        (format!("-g*{name}"), true),
                        (format!("-g *.rs --glob=*{name}"), true),
                        (format!("--iglob *{}", name.to_ascii_uppercase()), true),
                        (
                            format!("--glob-case-insensitive -g *{}", name.to_ascii_uppercase()),
                            true,
                        ),
                    ]) {
                        for mode in ["--files", "R1_"] {
                            let args: Vec<_> = opts.split_whitespace().collect();
                            let result = std::process::Command::new("rg")
                                .env_clear()
                                .env("PATH", std::env::var_os("PATH").ok_or(Error::Invalid)?)
                                .args(&args)
                                .arg(mode)
                                .arg(&dir)
                                .output()?;
                            assert!(result.status.success(), "{opts}: {:?}", result.stderr);
                            let out = String::from_utf8_lossy(&result.stdout);
                            let marker = if mode == "--files" {
                                name
                            } else {
                                "R1_private"
                            };
                            assert_eq!(out.contains(marker), hidden, "{opts} {mode} {name}");
                            if !hidden {
                                assert!(out.contains(if mode == "--files" {
                                    "visible.rs"
                                } else {
                                    "R1_visible"
                                }));
                            }
                            let flags = args
                                .iter()
                                .map(|arg| format!("'{arg}'"))
                                .collect::<Vec<_>>()
                                .join(" ");
                            let cmd = format!("rg {flags} {mode} {}", dir.display());
                            let approval = parse(&cmd);
                            if hidden {
                                assert!(approval.is_err(), "{cmd} {name}");
                            } else {
                                assert!(matches!(approval, Ok(Operation::Read(_))), "{cmd}");
                            }
                        }
                    }
                    std::fs::remove_file(path)?;
                }
            }
            Ok(())
        })
    }

    #[test]
    fn inv_v417_sec1_03_rg_metadata_is_not_an_operand() -> Result<()> {
        use std::fs;
        unknown_in_pair(|a, b, parse| {
            for root in [a, b] {
                let dir = root.join("docs");
                fs::create_dir(&dir)?;
                let cmd = format!("rg --files {}", dir.display());
                let source = root.join("source");
                fs::write(&source, "data")?;
                for name in [".gitignore", ".DS_Store"] {
                    let path = dir.join(name);
                    fs::write(&path, "target/\n")?;
                    assert!(matches!(parse(&cmd), Ok(Operation::Read(_))), "{name}");
                    assert!(parse(&format!("cat {}", path.display())).is_err());
                    fs::write(root.join(".hexignore"), format!("docs/{name}\n"))?;
                    assert!(parse(&cmd).is_err());
                    fs::remove_file(root.join(".hexignore"))?;
                    fs::remove_file(&path)?;
                    std::os::unix::fs::symlink(&source, &path)?;
                    assert!(parse(&cmd).is_err());
                    fs::remove_file(&path)?;
                    fs::hard_link(&source, &path)?;
                    assert!(parse(&cmd).is_err());
                    fs::remove_file(&path)?;
                    fs::create_dir(&path)?;
                    assert!(parse(&cmd).is_err());
                    fs::remove_dir(&path)?;
                }
                for name in [
                    ".env.local",
                    ".ssh",
                    ".hexagon",
                    ".hexignore",
                    ".mcp.json",
                    ".ignore",
                    ".rgignore",
                    "hooks.json",
                    ".gitignore",
                ] {
                    fs::write(dir.join(name), "!private\n")?;
                    assert!(parse(&cmd).is_err(), "{name}");
                    fs::remove_file(dir.join(name))?;
                }
            }
            Ok(())
        })
    }

    #[test]
    fn inv_v417_sec1_02_07_08_hint_never_changes_the_read_set() -> Result<()> {
        let (_tmp, root) = fixture()?;
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &[],
            red: &Red::new(),
            shell: true,
            skill: false,
        };
        let dir = root.path().join("nested");
        std::fs::create_dir(&dir)?;
        TestRunner::new(ProptestConfig {
            cases: 64,
            rng_seed: RngSeed::Fixed(0x41701),
            failure_persistence: None,
            ..Default::default()
        })
        .run(&("[a-z]{1,8}", any::<bool>()), |(name, explicit)| {
            let path = dir.join(&name);
            std::fs::write(&path, "safe")?;
            let cmd = format!("cat {}", path.display());
            let parse = |hint: &str| {
                let mut action = json!({"type":"read","path":hint});
                if explicit {
                    action["command"] = json!(cmd);
                }
                let item = json!({"command":cmd,"cwd":root.path(),"commandActions":[action]});
                ctx.parse_codex("commandExecution", &item, &item)
            };
            let expected = vec![format!("nested/{name}")];
            prop_assert!(matches!(parse(&name), Ok(Operation::Read(paths)) if paths==expected));
            let fake = format!("other-{name}");
            prop_assert!(parse(&fake).is_err());
            std::fs::remove_file(&path)?;
            Ok(())
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    #[test]
    fn inv_v414_sec2_rg_git_walk() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            for dir in [a, b] {
                std::fs::create_dir(dir.join(".git"))?;
                std::fs::write(dir.join("note"), "match")?;
                for cmd in ["rg --files", "rg match"] {
                    let line = format!("{cmd} {}", dir.display());
                    assert!(matches!(parse(&line), Ok(Operation::Read(_))), "{line}");
                }
            }
            assert!(parse("rg --files").is_ok());
            let mut runner = TestRunner::new(ProptestConfig {
                cases: 64,
                rng_seed: RngSeed::Fixed(0x41502),
                failure_persistence: None,
                ..Default::default()
            });
            runner
                .run(
                    &(
                        prop::sample::select(vec![
                            "--hidden",
                            "--no-ignore",
                            "-.",
                            "-u",
                            "-uuu",
                            "-g *",
                            "--glob=*",
                            "--pre=cat",
                        ]),
                        any::<bool>(),
                    ),
                    |(flag, first)| {
                        let cmd = if first {
                            format!("rg {flag} match .")
                        } else {
                            format!("rg --files . {flag}")
                        };
                        prop_assert!(parse(&cmd).is_err());
                        Ok(())
                    },
                )
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            for cmd in [
                "find .",
                "rg --files .git",
                "rg --files -g '*'",
                "rg --files -g '*.git' -g '*.rs'",
                "rg --files -g '*.GITIGNORE'",
                "rg --files -t all",
                "rg --files --type all",
                "rg --files --type=all",
                "rg --files --iglob '*.rs'",
                "rg --files -ig'*.gitignore'",
                "rg --files --hidden",
                "rg --files -.",
                "rg --files -u",
                "rg --no-ignore match .",
                "rg --files --no-ignore-vcs",
                "rg --files --unrestricted",
                "RIPGREP_CONFIG_PATH=x rg --files",
                "python3 -c x",
            ] {
                assert!(parse(cmd).is_err(), "{cmd}");
            }
            std::fs::create_dir(b.join(".git/info"))?;
            for name in [
                ".gitignore",
                ".git/info/exclude",
                ".ignore",
                ".rgignore",
                ".env",
                ".ssh",
                ".hexagon",
                ".hexignore",
            ] {
                std::fs::write(b.join(name), "!.git")?;
                assert!(
                    parse(&format!("rg --files {}", b.display())).is_err(),
                    "{name}"
                );
                std::fs::remove_file(b.join(name))?;
            }
            Ok(())
        })
    }

    #[test]
    fn v414_fix1_real_walk_budget_is_per_request() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            let fill = |dir: &Path, n| -> Result<()> {
                std::fs::create_dir(dir)?;
                for i in 0..n {
                    std::fs::write(dir.join(i.to_string()), "match")?;
                }
                Ok(())
            };
            let read = |cmd: &str| matches!(parse(cmd), Ok(Operation::Read(_)));
            let full = a.join("full");
            fill(&full, 256)?;
            assert!(read("find full"));
            std::fs::write(full.join("extra"), "match")?;
            assert!(parse("find full").is_err());
            fill(&a.join("left"), 160)?;
            fill(&b.join("right"), 160)?;
            fill(&a.join("small"), 96)?;
            let right = b.join("right");
            assert!(read(&format!(
                "find small && rg --files {}",
                right.display()
            )));
            assert!(parse(&format!("find left && rg --files {}", right.display())).is_err());
            assert!(parse(&format!("find left {}", right.display())).is_err());
            assert!(parse("find left && find left").is_err());
            Ok(())
        })
    }

    #[test]
    fn v414_fix1_execute_and_unknown_require_real_files() -> Result<()> {
        let (_tmp, root) = fixture()?;
        std::fs::write(root.path().join("note"), "match")?;
        std::fs::write(root.path().join(".env"), "match")?;
        std::os::unix::fs::symlink(root.path(), root.path().join("escape"))?;
        let find = json!({"toolCall":{"kind":"execute","rawInput":{"cmd":"find . -maxdepth 4 -type f | sort"}}});
        assert!(Operation::parse(&find, &root, &Red::new(), true, true).is_err());
        for cmd in [
            "grep -R match .",
            "grep -R match note",
            "cat note | grep match",
        ] {
            for request in [
                json!({"tool_name":"Bash","input":{"command":cmd}}),
                json!({"toolCall":{"kind":"execute","rawInput":{"command":cmd}}}),
                json!({"toolCall":{"kind":"other","name":"runner","rawInput":{"command":cmd}}}),
            ] {
                let op = Operation::parse(&request, &root, &Red::new(), true, true);
                assert_eq!(op.is_ok(), !cmd.ends_with('.'), "{request}");
            }
        }
        Ok(())
    }

    #[test]
    fn v414_fix1_verified_compound_search_targets() -> Result<()> {
        unknown_in_pair(|a, _, parse| {
            std::fs::create_dir(a.join("folder"))?;
            std::fs::write(a.join("folder/.env"), "match")?;
            std::fs::write(a.join("existing"), "match")?;
            let check = |tail: &str| parse(&format!("cat > file <<'EOF'\nmatch\nEOF\n{tail}"));
            for tail in [
                "grep match file",
                "rg match existing",
                "cat file | grep -q match",
            ] {
                assert!(
                    matches!(check(tail), Ok(Operation::DirectCommand(..))),
                    "{tail}"
                );
            }
            for tail in [
                "grep -R match .",
                "rg match folder",
                "grep match missing",
                "cat file | grep -R match",
                "grep match *",
                "test \"$(grep -R match folder)\" = ok",
            ] {
                assert!(check(tail).is_err(), "{tail}");
            }
            std::fs::create_dir(a.join("file"))?;
            assert!(check("grep match file").is_err());
            Ok(())
        })
    }

    #[test]
    fn v414_fix4_find_depth_and_filter_compose() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let (_one, root) = fixture()?;
        let (_two, other) = fixture()?;
        let meta = other.path().metadata()?;
        let ctx = ParseCtx {
            root: &root,
            linked_roots: &[agent::live::LinkedNativeRoot {
                root: other.path().into(),
                alias: "atlas".into(),
                read_only: true,
                identity: (meta.dev(), meta.ino()),
            }],
            red: &Red::new(),
            shell: true,
            skill: false,
        };
        for dir in [root.path(), other.path()] {
            std::fs::create_dir_all(dir.join("a/b/c"))?;
            std::fs::write(dir.join("a/b/c/.env"), "synthetic")?;
            let cmd = |expr: &str| {
                let command = format!("find . {expr}");
                ctx.parse(&json!({"item":{"type":"commandExecution","cwd":dir,"command":command,"commandActions":[{"type":"unknown","command":command}]}}),true)
            };
            let both = "-maxdepth 3 -not -path '*/.git/*'";
            assert!(matches!(cmd(both), Ok(Operation::Read(_))), "{dir:?}");
            assert!(matches!(cmd("-maxdepth 3"), Ok(Operation::Read(_))));
            assert!(cmd("-not -path '*/.git/*'").is_err());
            assert!(cmd("-maxdepth 4 -not -path '*/.git/*'").is_err());
            let mut runner = TestRunner::new(ProptestConfig {
                cases: 48,
                rng_seed: RngSeed::Fixed(0x0414_0401),
                failure_persistence: None,
                ..Default::default()
            });
            runner
                .run(
                    &(
                        0..6usize,
                        any::<bool>(),
                        any::<bool>(),
                        prop::sample::select(vec!["-print", "-print0", "-ls"]),
                    ),
                    |(depth, or, group, action)| {
                        let predicate = if group {
                            r"\( -not -path '*/.git/*' \)"
                        } else {
                            "! -path '*/.git/*'"
                        };
                        let join = if or { "-o" } else { "-a" };
                        let expr = format!("-maxdepth {depth} {predicate} {join} {action}");
                        prop_assert_eq!(
                            matches!(cmd(&expr), Ok(Operation::Read(_))),
                            !or && depth < 4,
                            "{}",
                            expr
                        );
                        Ok(())
                    },
                )
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            for bad in [
                "-maxdepth 3 -not -path '*/.git/*' -o -print",
                "-maxdepth 3 -name .git -prune -print",
                "-maxdepth 3 -not -path '*/.env*'",
                "-maxdepth 3 -not -path '*/.git/*' -delete",
                "-maxdepth nope -not -path '*/.git/*'",
                "-maxdepth 3 -print -a ! -path '*/.git/*'",
                "-maxdepth 3 -name .git -print",
                "-maxdepth 3 -depth -name .git -prune -o -print",
            ] {
                assert!(cmd(bad).is_err(), "{bad}");
            }
            std::fs::create_dir(dir.join(".git"))?;
            std::fs::write(dir.join(".git/marker"), "synthetic")?;
            assert!(cmd(both).is_err());
            let prune = "-maxdepth 3 -name .git -prune -o -print";
            assert!(matches!(cmd(prune), Ok(Operation::Read(_))));
            std::os::unix::fs::symlink(dir.join("a"), dir.join("link"))?;
            assert!(cmd(prune).is_err());
        }
        Ok(())
    }

    #[test]
    fn v414_sec2_search_color_consumption() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            for dir in [a, b] {
                std::fs::write(dir.join("note"), "never")?;
                std::fs::write(dir.join(".hexignore"), "masked\n")?;
                std::fs::write(dir.join("masked"), "never")?;
                for head in ["grep --color=never", "rg --color never", "rg --color=never"] {
                    assert!(
                        matches!(parse(&format!("{head} never {}/note",dir.display())),Ok(Operation::Read(ps)) if ps.len()==1 && ps[0].ends_with("note"))
                    );
                }
                for head in [
                    "grep --color never",
                    "grep -n --color never",
                    "grep --color=never never",
                    "rg --color never never",
                ] {
                    let cmd = format!("{head} {}/masked {}/note", dir.display(), dir.display());
                    assert!(parse(&cmd).is_err(), "{cmd}");
                }
            }
            Ok(())
        })
    }

    #[test]
    fn v414_sec3_native_paths_are_literal() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            std::fs::write(b.join("README.md"), "linked")?;
            let local = a.join("atlas:");
            let check = || -> Result<()> {
                for cmd in [
                    "cat atlas://README.md",
                    "ls atlas://",
                    "ls atlas://.",
                    "cat atlas:/README.md",
                ] {
                    assert!(parse(cmd).is_err(), "{cmd}");
                }
                let path = b.join("README.md").display().to_string();
                assert!(
                    matches!(parse(&format!("cat {path}")),Ok(Operation::Read(ps)) if ps==[path])
                );
                Ok(())
            };
            std::fs::create_dir(&local)?;
            std::fs::write(local.join("README.md"), "local")?;
            std::fs::write(a.join(".hexignore"), "atlas:/README.md\n")?;
            check()?;
            std::fs::remove_dir_all(&local)?;
            std::os::unix::fs::symlink(b, &local)?;
            check()
        })
    }

    #[test]
    fn v414_sec4_find_output_proof() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            for dir in [a, b] {
                std::fs::write(dir.join("note"), "ordinary")?;
                for expr in [
                    "! -path '*/.git/*'",
                    "-not -path '*/.git' -print",
                    "-name .git -prune -o -print",
                ] {
                    let cmd = format!("find {} {expr}", dir.display());
                    assert!(matches!(parse(&cmd), Ok(Operation::Read(_))), "{cmd}");
                }
                std::fs::create_dir(dir.join(".git"))?;
                std::fs::write(dir.join(".git/marker"), "synthetic")?;
                let mut seed = 414u32;
                for i in 0..64 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let action = ["-print", "-ls", "-print0"][(seed as usize) % 3];
                    let expr = match i % 4 {
                        0 => format!("! -path '*/.git/*' -o {action}"),
                        1 => format!("-name .git -prune {action}"),
                        2 => format!("-not -path '*/.git' -or -name .git -prune -a {action}"),
                        _ => format!("{action} -a ! -path '*/.git/*'"),
                    };
                    let cmd = format!("find {} {expr}", dir.display());
                    assert!(parse(&cmd).is_err(), "{cmd}");
                }
                let cmd = format!("find {} -name .git -prune -o -print", dir.display());
                assert!(matches!(parse(&cmd), Ok(Operation::Read(_))), "{cmd}");
            }
            Ok(())
        })
    }

    #[test]
    fn v414_sec1_only_explicit_search_files() -> Result<()> {
        unknown_in_pair(|a, b, parse| {
            for dir in [a, b] {
                std::fs::write(dir.join("README.md"), "ordinary match")?;
                std::fs::write(dir.join(".hexignore"), "masked\n")?;
                for name in [".env", "masked", "hooks.json"] {
                    std::fs::write(dir.join(name), "synthetic match")?;
                }
                std::fs::hard_link(dir.join("masked"), dir.join("hard"))?;
                std::os::unix::fs::symlink(if dir == a { b } else { a }, dir.join("escape"))?;
                for head in [
                    "rg match",
                    "rg --hidden --no-ignore match",
                    "grep -r match",
                    "grep -R match",
                    "grep --directories=recurse match",
                ] {
                    let file = dir.join("README.md");
                    assert!(
                        matches!(parse(&format!("{head} {}",file.display())),Ok(Operation::Read(ps)) if ps.len()==1 && ps[0].ends_with("README.md"))
                    );
                    for arg in ["", "README.md/..", "masked", "hard", "escape/README.md"] {
                        let cmd = format!("{head} {}", dir.join(arg).display());
                        assert!(parse(&cmd).is_err(), "{cmd}");
                    }
                    assert!(parse(head).is_err(), "{head}");
                }
            }
            Ok(())
        })
    }

    #[test]
    fn inv_v412_sec1_01_to_06_rw_ro_static_reads_for_loop_printf_and_negatives() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let tmp = tempfile::tempdir_in("/tmp")?;
        let base = tmp.path().canonicalize()?;
        let rw_dir = base.join("ray-studio");
        let ro_dir = base.join("optics-atlas");
        std::fs::create_dir_all(&rw_dir)?;
        std::fs::create_dir_all(&ro_dir)?;
        // Unborn HEAD git repo on RW root + UTF-8 filename 需求.md
        let _ = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&rw_dir)
            .status()?;
        std::fs::write(rw_dir.join("需求.md"), "# 光学需求\n")?;
        std::fs::write(rw_dir.join(".env"), "API_KEY=secret\n")?;
        std::fs::write(ro_dir.join("README.md"), "# Optics Atlas\n")?;
        std::fs::write(ro_dir.join("media.json"), "{\"n\":1.5}\n")?;
        std::fs::write(ro_dir.join("vectors.json"), "{\"v\":[1,0,0]}\n")?;
        // chmod -R a-w (0o555 dir / 0o444 files) on RO linked root
        for f in ["README.md", "media.json", "vectors.json"] {
            std::fs::set_permissions(ro_dir.join(f), std::fs::Permissions::from_mode(0o444))?;
        }
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555))?;
        let ro_meta = std::fs::metadata(&ro_dir)?;
        let links = vec![agent::live::LinkedNativeRoot {
            alias: "atlas".into(),
            root: ro_dir.clone(),
            identity: (ro_meta.dev(), ro_meta.ino()),
            read_only: true,
        }];
        let scope = crate::memory::WorkspaceScope::resolve(Some(&rw_dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let root = Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen".into(),
            crate::auth::workspace::fingerprint(&rw_dir)?,
            rw_dir.clone(),
        )?;
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            red: &red,
            linked_roots: &links,
            shell: true,
            skill: false,
        };
        let atlas = ro_dir.display();
        let parse_codex = |cmd: &str, actions: Value| {
            let item = json!({"command": cmd, "cwd": rw_dir, "commandActions": actions});
            ctx.parse_codex("commandExecution", &item, &item)
        };
        let unknown = |cmd: &str| json!([{"type": "unknown", "command": cmd}]);

        std::fs::create_dir(rw_dir.join("docs"))?;
        // INV-V413-SEC1: the same physically read-only linked checkout as the five-member group.
        for cmd in [
            "find ./docs @ -maxdepth 3 2>/dev/null",
            "ls -la @ 2>&1",
            "for f in @/README.md @/media.json; do cat \"$f\" 2>/dev/null; done",
            "find ./docs -not -path '*/.git/*'",
            "find ./docs -name .git -prune -o -print",
            "rg -g '!.git/**' 声学 需求.md",
            "grep --exclude-dir=.git -rnE 声学 需求.md",
            "rg -S --smart-case --files-with-matches --color never 声学 -n @/README.md",
            r"find ./docs -maxdepth 3 \( -type f -o -type d \) -ls",
            "sort -k1,1n --unique @/README.md",
            "tree --noreport --dirsfirst -I .git @",
            "file --mime-type @/README.md",
            r"printf '%-20s\t' hello",
            "du -sh @",
            "cd @ && ls -la; head -n 40 README.md",
            "cd @\nls -la",
            "# top level\nls -la @",
        ] {
            let cmd = cmd.replace('@', &atlas.to_string());
            assert!(
                matches!(parse_codex(&cmd, unknown(&cmd)), Ok(Operation::Read(_))),
                "{cmd}"
            );
        }
        for cmd in [
            "cat .git/config",
            "find . -name .git -print",
            "find . ! -name .git -prune",
            r"find . ! \( ! -path '*/.git/*' \)",
            "find . -not -not -path '*/.git/*'",
            "rg -- '.git' file",
            "rg -g '!.env*' abc .",
            "rg foo --pre cmd",
            "find . -not -path '*/.env*'",
            "rg -g '!.git/**' foo .git/HEAD",
            "grep --exclude-dir=.ssh foo .",
            "tree -I hooks.json .",
            "find -L .",
            "find -H .",
            "find . -exec cat",
            "find . -delete",
            "find . -fprint out",
            "sort -o out",
            "rg --pre cat foo",
            "grep -P foo .",
            "file -f list",
            "sed -i s/a/b/ file",
            "cd @; touch x",
            "cd @ && rm README.md",
            "cat > atlas://",
            "ls @ >out",
            "ls @ >/dev/null",
            "ls @ 1>&2",
            "ls @ 2>&1 > /dev/null",
            "ls @ <input",
            "ls @ >>out",
            "ls @ >|out",
            "ls @ 2>/dev/null >out",
            "ls @ 2>&1 <input",
            "ls -la atlas://",
            "ls atlas://.",
            "cat atlas://",
            "cat @/.env",
            "python3 -c 'print(1)' @",
            "node -e '1' @",
            "curl @",
            "wget @",
            "nc @",
            "sudo ls @",
        ] {
            let cmd = cmd.replace('@', &atlas.to_string());
            assert!(parse_codex(&cmd, unknown(&cmd)).is_err(), "{cmd}");
        }
        // INV-V412-SEC1-01: Direct RW+RO reads (sed 1,+120p, --quiet, nl -w4, od, rg --color=never, ls --color=never, cat --number, wc --lines)
        for cmd in [
            "sed -n '1,120p' 需求.md".to_owned(),
            format!("sed -n '1,+120p' 需求.md {atlas}/README.md"),
            format!("sed --quiet '1,+120p' {atlas}/media.json"),
            format!("nl -ba -w4 {atlas}/README.md | sed -n '1,20p'"),
            format!("od -An -tx1 {atlas}/media.json"),
            format!("rg --files --color=never {atlas} && cat 需求.md"),
            format!("ls --color=never --all {atlas} && cat --number 需求.md"),
            format!("wc --lines 需求.md {atlas}/vectors.json"),
            format!("cd {atlas} && cat README.md"),
        ] {
            let op = parse_codex(&cmd, unknown(&cmd))?;
            assert!(matches!(op, Operation::Read(_)), "expected Read for: {cmd}");
        }

        // INV-V412-SEC1-02: printf banners + compound RW+RO reads
        let banner_cmd = format!(
            "printf '=== 需求.md ===\\n' && cat 需求.md && printf '\\n--- %s ---\\n' {atlas}/README.md && cat {atlas}/README.md && printf -- '--- %s ---\\n' 需求.md"
        );
        assert!(matches!(
            parse_codex(&banner_cmd, unknown(&banner_cmd))?,
            Operation::Read(_)
        ));
        for bad_printf in [
            "printf -v X '%s' 需求.md",
            "printf '%n' 1",
            "printf '%x' 1",
            r"printf '\x41'",
        ] {
            assert!(
                parse_codex(bad_printf, unknown(bad_printf)).is_err(),
                "must reject: {bad_printf}"
            );
        }

        // INV-V412-SEC1-03: single-line & multi-line static for-loop batch reads
        let for_single = format!(
            "for f in 需求.md {atlas}/README.md {atlas}/media.json {atlas}/vectors.json; do echo \"=== $f ===\"; cat \"$f\"; done"
        );
        let op = parse_codex(&for_single, json!([{"type": "unknown"}]))?;
        let Operation::Read(paths) = op else {
            return Err(Error::Invalid);
        };
        assert!(paths.len() >= 4, "expected all 4 paths, got {paths:?}");

        let for_multi = format!(
            "for f in 需求.md {atlas}/README.md {atlas}/media.json {atlas}/vectors.json\ndo\n  printf '\\n--- %s ---\\n' \"$f\"\n  sed -n '1,+120p' \"$f\"\ndone"
        );
        assert!(matches!(
            parse_codex(&for_multi, unknown(&for_multi))?,
            Operation::Read(_)
        ));

        // INV-V412-SEC1-04: Security negative controls (hard fail-closed)
        for bad in [
            "for f in 需求.md .env; do cat \"$f\"; done".to_owned(),
            "for f in .git/config; do cat \"$f\"; done".to_owned(),
            "for f in .hexagon/hooks.json; do cat \"$f\"; done".to_owned(),
            "for f in ~/.ssh/id_rsa; do cat \"$f\"; done".to_owned(),
            "for f in ../outside; do cat \"$f\"; done".to_owned(),
            format!("for f in {atlas}/*; do cat \"$f\"; done"),
            format!("for f in {atlas}/README.md; do echo $(ls); cat \"$f\"; done"),
            format!("for f in {atlas}/README.md; do cat \"$f\" > {atlas}/out.txt; done"),
            format!("for f in {atlas}/README.md; do rm \"$f\"; done"),
            format!("for f in {atlas}/README.md; do cat \"$OTHER\"; done"),
            "python3 -c 'print(open(\"需求.md\").read())'".to_owned(),
            "node -e 'console.log(1)'".to_owned(),
            "perl -e 'print 1'".to_owned(),
            "curl https://example.invalid".to_owned(),
            // INV-V412-SEC1-05: RO linked root writes rejected
            format!("touch {atlas}/x.txt"),
            format!("echo hi > {atlas}/x.txt"),
            format!("cd {atlas} && touch x.txt"),
        ] {
            assert!(
                parse_codex(&bad, unknown(&bad)).is_err(),
                "must fail closed: {bad}"
            );
        }
        // Dynamic/mutating RW for-loops and unsafe loop variables/positions/splitting
        // must NEVER be classified as Operation::Read (Fix #1).
        std::fs::write(rw_dir.join("space file.md"), "spaced\n")?;
        for non_read in [
            "for f in 需求.md; do echo $(ls); cat \"$f\"; done",
            "for f in 需求.md; do cat \"$f\" > out.txt; done",
            "for f in 需求.md; do rm \"$f\"; done",
            "for f in 需求.md; do cat \"$OTHER\"; done",
            "for f in 需求.md; do for g in 需求.md; do cat \"$g\"; done; done",
            "for PATH in 需求.md; do cat \"$PATH\"; done",
            "for IFS in 需求.md; do cat \"$IFS\"; done",
            "for path in 需求.md; do cat \"$path\"; done",
            "for LD_PRELOAD in 需求.md; do cat \"$LD_PRELOAD\"; done",
            "for fpath in 需求.md; do cat \"$fpath\"; done",
            "for cdpath in 需求.md; do cat \"$cdpath\"; done",
            "for manpath in 需求.md; do cat \"$manpath\"; done",
            "for argv in 需求.md; do cat \"$argv\"; done",
            "for _x in 需求.md; do cat \"$_x\"; done",
            "for Foo in 需求.md; do cat \"$Foo\"; done",
            "for cmd in cat; do \"$cmd\" 需求.md; done",
            "for cmd in cat; do $cmd 需求.md; done",
            "for p in at; do \"c$p\" 需求.md; done",
            "for f in \"space file.md\"; do cat $f; done",
            "for f in {需求.md,space}; do cat \"$f\"; done",
        ] {
            assert!(
                !matches!(
                    parse_codex(non_read, unknown(non_read)),
                    Ok(Operation::Read(_))
                ),
                "must never auto-allow as Read: {non_read}"
            );
        }
        // Double-quoted loop variable with spaced filename matches shell argv 1:1.
        assert!(matches!(
            parse_codex(
                "for f in \"space file.md\"; do cat \"$f\"; done",
                unknown("for f in \"space file.md\"; do cat \"$f\"; done"),
            )?,
            Operation::Read(_)
        ));

        // INV-V412-SEC1-06: commandActions multi-target listFiles / search alignment
        let multi_ls = format!("ls . {atlas}");
        let actions = json!([
            {"type": "listFiles", "command": multi_ls, "path": "."},
            {"type": "listFiles", "command": multi_ls, "path": ro_dir}
        ]);
        assert!(matches!(
            parse_codex(&multi_ls, actions)?,
            Operation::Read(_)
        ));
        let forged = json!([
            {"type": "listFiles", "command": multi_ls, "path": "."},
            {"type": "listFiles", "command": multi_ls, "path": "/etc"}
        ]);
        assert!(parse_codex(&multi_ls, forged).is_err());

        // Restore write bit so tempdir cleanup succeeds cleanly
        let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));
        for f in ["README.md", "media.json", "vectors.json"] {
            let _ =
                std::fs::set_permissions(ro_dir.join(f), std::fs::Permissions::from_mode(0o644));
        }
        Ok(())
    }

    #[test]
    fn inv_v412_sec5_01_to_07_skill_discovery_whitelist_physical_and_isolation() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().canonicalize()?;
        let skills = dir.join(".hexagon/skills");
        std::fs::create_dir_all(skills.join("moon"))?;
        std::fs::create_dir_all(skills.join("太阳"))?;
        std::fs::write(
            skills.join("moon/SKILL.md"),
            "---\nname: moon\ndescription: Moon\n---\nMoon skill\n",
        )?;
        std::fs::write(
            skills.join("太阳/SKILL.md"),
            "---\nname: 太阳\ndescription: Sun\n---\nSun skill\n",
        )?;
        std::fs::write(skills.join(".DS_Store"), "finder-meta")?;
        std::fs::write(dir.join(".hexagon/hooks.json"), "{}")?;
        std::fs::write(skills.join("moon/script.sh"), "echo hi")?;
        let scope = crate::memory::WorkspaceScope::resolve(Some(&dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let root = Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen".into(),
            crate::auth::workspace::fingerprint(&dir)?,
            dir.clone(),
        )?;
        let red = Red::new();
        let ctx = ParseCtx {
            root: &root,
            red: &red,
            linked_roots: &[],
            shell: true,
            skill: false,
        };
        let parse_codex = |cmd: &str| {
            let item = json!({"command": cmd, "cwd": dir});
            ctx.parse_codex("commandExecution", &item, &item)
        };

        // INV-V412-SEC5-01: Allowed read-only discovery commands (including .DS_Store present)
        for ok in [
            "ls .hexagon/skills".to_owned(),
            "ls -la .hexagon/skills/".to_owned(),
            "find .hexagon/skills -maxdepth 2 -name SKILL.md".to_owned(),
            "find .hexagon/skills -maxdepth 2 -type f -name SKILL.md -print".to_owned(),
            "find .hexagon/skills -maxdepth 1 -type d".to_owned(),
            "find .hexagon/skills -maxdepth 1 -type d -print".to_owned(),
            "find .hexagon/skills -maxdepth 1 -print".to_owned(),
            "rg --files -g SKILL.md .hexagon/skills".to_owned(),
            "rg --files -g '*/SKILL.md' .hexagon/skills | sort".to_owned(),
            format!("cd {} && ls .hexagon/skills", dir.display()),
        ] {
            let op = parse_codex(&ok)?;
            assert!(matches!(op, Operation::Read(_)), "must allow: {ok}");
        }

        // INV-V412-SEC5-02: Bilingual ASCII + CJK SKILL.md reads continue passing
        assert!(matches!(
            parse_codex("cat .hexagon/skills/moon/SKILL.md .hexagon/skills/太阳/SKILL.md")?,
            Operation::Read(_)
        ));

        // INV-V412-SEC5-03 & 04 & 07 + Fix #5: Forbidden enumeration, find ordering, metadata bypass, writes
        for bad in [
            "ls -R .hexagon/skills",
            "ls --recursive .hexagon/skills",
            "find .hexagon/skills",
            "find .hexagon/skills -print -name SKILL.md",
            "find .hexagon/skills -maxdepth 2 -print -name SKILL.md",
            "find .hexagon/skills -maxdepth 1 -print -name SKILL.md",
            "find .hexagon/skills -maxdepth 1 -print -type d",
            "find .hexagon/skills -maxdepth 2 -print",
            "find .hexagon/skills -maxdepth 2 -name SKILL.md -print -print",
            "find .hexagon/skills -print0 -name SKILL.md",
            "find .hexagon/skills -ls -name SKILL.md",
            "find .hexagon/skills -printf '%p\\n' -name SKILL.md",
            "find .hexagon/skills -name SKILL.md -o -print",
            "find .hexagon/skills -name SKILL.md -or -print",
            "find .hexagon/skills ! -name SKILL.md",
            "rg --files .hexagon/skills",
            "rg --files --hidden -g SKILL.md .hexagon/skills",
            "rg --files --no-ignore -g SKILL.md .hexagon/skills",
            "rg -n foo .hexagon/skills",
            "ls .hexagon",
            "find .hexagon -maxdepth 1",
            "ls .hexagon/skills/moon",
            "cat .hexagon/hooks.json",
            "cat .hexagon/skills/moon/script.sh",
            "cat .hexagon/skills/*/SKILL.md",
            "ls ././.hexagon/skills",
            "ls .hexagon/skills > out.txt",
            "ls .hexagon/skills || true",
        ] {
            assert!(parse_codex(bad).is_err(), "must reject: {bad}");
            if bad.starts_with("find .hexagon/skills") {
                assert!(
                    tools::shell_risk::extract_readonly_inspection_paths(bad).is_none(),
                    "shell_risk::extract_find must also reject: {bad}"
                );
            }
        }

        // INV-V412-SEC5-06: shared bound_path & non-command callers stay 100% isolated
        assert!(bound_path(".hexagon/skills", &root, &[], false, true, false).is_err());
        assert!(
            parse_acp_read(
                &json!({"filePath": skills}),
                &[json!({"path": skills})],
                &root,
                true,
                &[]
            )
            .is_err()
        );

        // INV-V412-SEC5-05: Physical & .hexignore checks (symlink child, .env child, 0o777, .hexignore)
        std::os::unix::fs::symlink(dir.join(".hexagon/hooks.json"), skills.join("link-child"))?;
        assert!(parse_codex("ls .hexagon/skills").is_err());
        std::fs::remove_file(skills.join("link-child"))?;

        std::fs::create_dir(skills.join(".env"))?;
        assert!(parse_codex("ls .hexagon/skills").is_err());
        std::fs::remove_dir(skills.join(".env"))?;

        std::fs::set_permissions(&skills, std::fs::Permissions::from_mode(0o777))?;
        assert!(parse_codex("ls .hexagon/skills").is_err());
        std::fs::set_permissions(&skills, std::fs::Permissions::from_mode(0o755))?;

        std::fs::write(dir.join(".hexignore"), ".hexagon/skills/moon/\n")?;
        assert!(parse_codex("ls .hexagon/skills").is_err());
        std::fs::remove_file(dir.join(".hexignore"))?;
        assert!(matches!(
            parse_codex("ls .hexagon/skills")?,
            Operation::Read(_)
        ));

        // Fix #3: `.DS_Store` symlink or hardlink (nlink == 2) MUST fail closed in BOTH
        // approval-time (`parse_codex`) and commit-time (`bound_skill_discovery_dir` /
        // `check_skill_discovery_dir`) re-verification, while regular single-link passes.
        let ds_store = skills.join(".DS_Store");
        std::fs::remove_file(&ds_store)?;
        std::os::unix::fs::symlink(dir.join(".hexagon/hooks.json"), &ds_store)?;
        assert!(parse_codex("ls .hexagon/skills").is_err());
        assert!(approval::bound_skill_discovery_dir(".hexagon/skills", &root, &[]).is_err());
        std::fs::remove_file(&ds_store)?;

        let outside_file = dir.join("hardlink-source.txt");
        std::fs::write(&outside_file, "linked")?;
        std::fs::hard_link(&outside_file, &ds_store)?;
        assert!(parse_codex("ls .hexagon/skills").is_err());
        assert!(approval::bound_skill_discovery_dir(".hexagon/skills", &root, &[]).is_err());
        std::fs::remove_file(&ds_store)?;
        std::fs::remove_file(&outside_file)?;

        std::fs::write(&ds_store, "regular-single-link")?;
        assert!(matches!(
            parse_codex("ls .hexagon/skills")?,
            Operation::Read(_)
        ));
        assert!(approval::bound_skill_discovery_dir(".hexagon/skills", &root, &[]).is_ok());
        Ok(())
    }
}
