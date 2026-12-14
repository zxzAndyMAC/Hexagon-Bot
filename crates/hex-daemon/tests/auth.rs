use hex_daemon::auth::*;
use static_assertions::assert_not_impl_any;
use std::time::Duration;
use uuid::Uuid;
assert_not_impl_any!(Authorized<Uuid,Op>:Clone,serde::de::DeserializeOwned,serde::Serialize, std::fmt::Debug);
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn challenge_and_permit_are_single_use_bound_to_exact_live_connection() -> Test {
    let gate = AuthGate::new([1; 32]);
    let key = AppKey::new([1; 32]);
    let c = gate.challenge()?;
    let proof = key.prove(c.bytes());
    assert!(gate.accept(gate.challenge()?, &proof).is_err());
    let local = gate.accept(c, &proof)?;
    let target = Uuid::now_v7();
    let issue = || gate.issue(&local, target, Op::Install, Duration::from_secs(1));
    gate.consume(&local, target, Op::Install, issue()?)?;
    assert!(
        gate.consume(&local, Uuid::now_v7(), Op::Install, issue()?)
            .is_err()
    );
    assert!(
        gate.consume(&local, target, Op::Keychain, issue()?)
            .is_err()
    );
    let c = gate.challenge()?;
    let proof = key.prove(c.bytes());
    let reconnect = gate.accept(c, &proof)?;
    assert!(
        gate.consume(&reconnect, target, Op::Install, issue()?)
            .is_err()
    );
    let old = issue()?;
    gate.rotate(&local)?;
    assert!(gate.consume(&local, target, Op::Install, old).is_err());
    let expired = gate.issue(&local, target, Op::Install, Duration::from_millis(1))?;
    std::thread::sleep(Duration::from_millis(3));
    assert!(gate.consume(&local, target, Op::Install, expired).is_err());
    let revoked = issue()?;
    gate.revoke(&local)?;
    assert!(gate.consume(&local, target, Op::Install, revoked).is_err());
    assert!(issue().is_err());
    let remote = gate.remote();
    for op in [Op::Install, Op::Keychain, Op::Cua, Op::Cdp, Op::Run] {
        assert!(
            gate.issue(&remote, target, op, Duration::from_secs(1))
                .is_err()
        );
    }
    Ok(())
}
