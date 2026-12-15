//! Expired encoding fixtures, never grants.
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn frozen_host_proof_bytes() -> Test {
    fn check<T: Serialize + serde::de::DeserializeOwned>(line: &str) -> Test<T> {
        let (bytes, pin) = line.rsplit_once(' ').ok_or("fixture")?;
        let typed: T = serde_json::from_str(bytes)?;
        let encoded = serde_json::to_vec(&typed)?;
        assert_eq!(encoded, bytes.as_bytes());
        assert!(trust::matches_hash(pin, &Sha256::digest(&encoded)));
        Ok(typed)
    }
    let lines: Vec<_> = include_str!("attestation-vectors.txt").lines().collect();
    assert_eq!(lines.len(), 6);
    let c = check::<CredentialEnrollmentChallenge>(lines[0])?;
    check::<ConnectorAuthPlan>(lines[1])?;
    let p = check::<BackendUpdatePlan>(lines[2])?;
    let decision = check::<(BackendUpdatePlanId, BackendId, Sha256Hex, String)>(lines[3])?;
    assert!(trust::matches_hash(
        &decision.3,
        &Sha256::digest(p.display_command.as_bytes())
    ));
    assert_eq!(
        (&p.plan_id, &p.backend_id, &p.expected_pin),
        (&decision.0, &decision.1, &decision.2)
    );
    let resource = approval::digest(&(
        &p.plan_id,
        &p.backend_id,
        &p.expected_pin,
        &p.display_command,
    ))
    .map_err(|_| "resource")?;
    assert!(trust::matches_hash(
        "7a49c6c0d1b6d6bf001a0313b0f402506474a7a2d8998b290f32c885a7c77c36",
        &resource
    ));
    check::<NeedsYouEntry>(lines[4])?;
    check::<(NeedsYouDecision, Option<String>)>(lines[5])?;
    use approval::Request;
    let frame = wire::encode(&Request::DepositCredential {
        receipt_id: c.credential_receipt_id.as_str(),
        binding_digest: std::array::from_fn(|n| n as u8),
    })
    .map_err(|_| "encode")?;
    assert_eq!(&frame[..4], &180u32.to_be_bytes());
    assert_eq!(&frame[4..],br#"{"DepositCredential":{"receipt_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e03","binding_digest":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31]}}"#);
    assert_eq!(
        wire::encode(&"Rejected").map_err(|_| "encode")?,
        b"\x00\x00\x00\x0a\"Rejected\""
    );
    Ok(())
}
