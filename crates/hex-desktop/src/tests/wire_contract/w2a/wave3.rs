use super::*;
use stream::Pipe;

fn quota(b: &str) -> Vec<QuotaWindow> {
    [("5h", 18000), ("7d", 604800)]
        .into_iter()
        .map(|(name, duration): (&str, u32)| QuotaWindow {
            backend_id: Some(b.into()),
            pool_ref: "pool".into(),
            metric: "tokens".into(),
            window_id: name.into(),
            duration_s: Some(duration.into()),
            remaining_bps: Some(4000),
            reset_at_ms: None,
            observed_at_ms: 1.into(),
            valid_until_ms: None,
            source: "ledger".into(),
            trust_tier: QuotaTrustTier::LocalLedger,
            enforcement: QuotaEnforcement::Informational,
            burn_rate_eta_s: None,
        })
        .collect()
}

fn awake(mode: KeepAwakeMode) -> KeepAwakeState {
    KeepAwakeState {
        mode,
        active_assertion: false,
        active_task_count: 0,
        expires_at_ms: None,
        last_error: None,
    }
}

fn plan(b: &str) -> BackendUpdatePlan {
    BackendUpdatePlan {
        plan_id: "plan".into(),
        backend_id: b.into(),
        from_version: Some("1".into()),
        target_version: "2".into(),
        channel: "stable".into(),
        install_path_kind: BackendInstallPathKind::Managed,
        expected_pin: "a".repeat(64).into(),
        display_command: "display only".into(),
        rollback_hint: "rollback".into(),
        runnable: true,
        expires_at_ms: SafeU64::MAX,
    }
}

fn progress(p: &str, b: &str, n: u32) -> StreamPayload {
    StreamPayload::BackendUpdateProgress {
        event: BackendUpdateProgressEvent {
            plan_id: p.into(),
            backend_id: b.into(),
            seq: n.into(),
            stage: BackendUpdateStage::Installing,
            log_lines: vec![],
            done: false,
            error: None,
            timestamp_ms: 1.into(),
        },
    }
}

#[tokio::test]
async fn dual_windows_power_and_update_rpc() -> Test {
    let windows = |b: &str| S::QuotaWindows {
        backend_id: Some("b".into()),
        windows: quota(b),
        observed_at_ms: 1.into(),
    };
    rpc::query_pair(
        Q::GetQuotaWindows {
            backend_id: Some("b".into()),
        },
        windows("b"),
        [windows("wrong")],
    )
    .await?;
    use KeepAwakeMode::*;
    rpc::query_pair(Q::GetKeepAwake, S::KeepAwake { state: awake(Off) }, []).await?;
    rpc::command_pair(
        C::SetKeepAwakeMode {
            mode: AutoWhileActive,
            ttl_ms: None,
            reason: None,
        },
        A::KeepAwakeUpdated {
            state: awake(AutoWhileActive),
        },
        [A::KeepAwakeUpdated { state: awake(Off) }],
    )
    .await?;
    let updates = |b: &str| S::BackendUpdateList {
        updates: vec![BackendUpdateInfo {
            backend_id: b.into(),
            installed_version: None,
            latest_version: None,
            channel: "stable".into(),
            install_path_kind: BackendInstallPathKind::Managed,
            status: BackendUpdateStatus::Unknown,
            release_summary_lines: vec![],
            checked_at_ms: 1.into(),
            reason: None,
        }],
    };
    rpc::query_pair(
        Q::CheckBackendUpdate {
            backend_id: Some("b".into()),
        },
        updates("b"),
        [updates("wrong")],
    )
    .await?;
    rpc::command_pair(
        C::PrepareBackendUpdate {
            backend_id: "b".into(),
        },
        A::BackendUpdatePrepared { plan: plan("b") },
        [A::BackendUpdatePrepared {
            plan: plan("wrong"),
        }],
    )
    .await?;
    Ok(())
}

async fn rejects(pipe: &mut Pipe, frame: ServerFrame) -> Test {
    send(&mut pipe.io, &frame).await?;
    pipe.terminal(ServerFrame::Error {
        request_id: None,
        subscription_id: Some("sub".into()),
        error: invalid(),
    })
    .await
}

#[tokio::test]
async fn snapshot_scopes_and_unsubscribe() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let windows = |b: &str| StreamPayload::QuotaWindowsChanged {
        backend_id: Some("b".into()),
        windows: quota(b),
        observed_at_ms: 1.into(),
    };
    let mut q = Pipe::open(
        &m,
        &d,
        StreamTopic::QuotaWindows {
            backend_id: Some("b".into()),
        },
        "sub",
        Some(2.into()),
    )
    .await?;
    q.deliver(&event("sub", 7, windows("b"))).await?;
    rejects(&mut q, event("sub", 8, windows("c"))).await?;
    let mut k = Pipe::open(&m, &d, StreamTopic::KeepAwake, "power", None).await?;
    k.deliver(&event(
        "power",
        1,
        StreamPayload::KeepAwakeChanged {
            state: awake(KeepAwakeMode::Off),
        },
    ))
    .await?;
    k.cancel(&d).await
}

#[tokio::test]
async fn update_owner_first_frame_epoch_gap_and_resync() -> Test {
    let topic = StreamTopic::BackendUpdate {
        plan_id: "plan".into(),
    };
    for (outer, bad) in [
        (1, progress("plan", "other", 1)),
        (1, progress("wrong", "b", 1)),
        (1, progress("plan", "b", 2)),
        (2, progress("plan", "b", 2)),
    ] {
        let m = mock()?;
        assert!(m.peer.plan(&"plan".into()).is_none());
        assert_eq!(m.peer.remember_plan(&plan("b")), Ok(()));
        assert!(m.peer.remember_plan(&plan("other")).is_err());
        let d = desktop(&m);
        let mut p = Pipe::open(&m, &d, topic.clone(), "sub", Some(0.into())).await?;
        rejects(&mut p, event("sub", outer, bad)).await?;
    }
    let m = mock()?;
    let d = desktop(&m);
    let mut p = Pipe::open(&m, &d, topic.clone(), "sub", None).await?;
    p.deliver(&event("sub", 1, progress("plan", "b", 1)))
        .await?;
    rejects(&mut p, event("sub", 2, progress("plan", "other", 2))).await?;
    let mut p = Pipe::open(&m, &d, topic, "resume", Some(2.into())).await?;
    p.deliver(&event("resume", 3, progress("plan", "b", 3)))
        .await?;
    let resync = ServerFrame::ResyncRequired {
        subscription_id: "resume".into(),
        reason: "gap".into(),
        current_head_seq: 12.into(),
    };
    send(&mut p.io, &resync).await?;
    p.terminal(resync).await
}
