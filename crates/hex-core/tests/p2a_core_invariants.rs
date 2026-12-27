#![forbid(unsafe_code)]
use hex_core::{PrivacyShield, RepoFile, RepoLanguage, RepoMap, prompt_engine::estimate_tokens};

#[test]
fn local_declarations_editor_lines_and_utf16_ranges() -> Result<(), &'static str> {
    let source = "/* class Fake\n */ // function Miss()\nfunction changeWater(a) { const nested=0; }\nclass Pond {}\nconst data = 'let hidden'; let b; var c;\ninterface D {} type E = D; enum F {}\nconst re=/class Wrong/; const tpl = `a\nfunction NotReal()`;\n'🐠'; changeWater(b);";
    let mut hits = vec![];
    let file = RepoFile::scan_identifiers(
        "pond.cts",
        RepoLanguage::TypeScript,
        source,
        &PrivacyShield::absent(),
        |name, l, c, def| {
            if name == "changeWater" {
                hits.push((l, c, def));
            }
        },
    )
    .ok_or("scan")?;
    assert_eq!(hits, [(2, 9, true), (8, 6, false)]);
    let view = RepoMap::ui(&[&file], 600).ok_or("ui")?;
    assert_eq!(view.lines().count(), 10);
    for row in [
        "3: function changeWater(a)",
        "4: class Pond",
        "5: const data",
        "5: let b",
        "5: var c",
        "6: interface D",
        "6: type E",
        "6: enum F",
        "7: const re",
        "7: const tpl",
    ] {
        assert!(view.lines().any(|l| l == format!("pond.cts:{row}")));
    }
    let tiny = RepoMap::ui(&[&file], 10).ok_or("budget")?;
    assert!(estimate_tokens(&tiny) <= 10);
    let map = RepoMap::build("head", &[file], &[], &[]).ok_or("model")?;
    assert!(map.l1().contains("<<<") && map.l1().contains(">>>"));
    assert!(!view.contains("<<<") && !view.contains(">>>"));
    Ok(())
}
