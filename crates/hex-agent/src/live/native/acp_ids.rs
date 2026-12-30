use super::*;

pub(super) fn reserve(used: &mut HashMap<String, bool>, id: &str) -> bool {
    (used.len() < MAX_ACP_CALLS || used.contains_key(id))
        && used.insert(id.to_owned(), false).is_none()
}

#[test]
fn replay_retires_pending_acp_id_before_a_late_completion() -> Result<()> {
    let mut used = HashMap::new();
    assert!(reserve(&mut used, "id"));
    used.insert("id".into(), true);
    assert!(!reserve(&mut used, "id"));
    assert!(!opencode_acp::settle_call(
        &mut used,
        "id",
        "completed",
        |_, _| Err(Denied)
    )?);
    assert!(!reserve(&mut used, "id"));
    Ok(())
}
