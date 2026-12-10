use computer_use_worker::lane::{ActionAbi, Completion, Disconnected, Error, Lane, Uncertain};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::num::NonZeroU64;
use std::rc::Rc;

#[derive(Default)]
struct Mailbox {
    accepted: bool,
    lost: bool,
    receipt: Option<Vec<u8>>,
    starts: usize,
    requests: Vec<Value>,
    polls: usize,
    frees: usize,
    cancels: usize,
}
struct Fake(Rc<RefCell<Mailbox>>);
impl ActionAbi for Fake {
    type Request = Value;
    type Buffer = Vec<u8>;
    fn start(&mut self, request: &Value) -> Result<Option<NonZeroU64>, Disconnected> {
        let mut m = self.0.borrow_mut();
        m.starts += 1;
        m.requests.push(request.clone());
        if m.lost {
            return Err(Disconnected);
        }
        Ok(if m.accepted { NonZeroU64::new(1) } else { None })
    }
    fn poll(&mut self, id: NonZeroU64) -> Result<Option<Vec<u8>>, Disconnected> {
        assert_eq!(id.get(), 1);
        let mut m = self.0.borrow_mut();
        m.polls += 1;
        if m.lost {
            return Err(Disconnected);
        }
        Ok(m.receipt.take())
    }
    fn free(&mut self, _: Vec<u8>) {
        self.0.borrow_mut().frees += 1;
    }
    fn cancel(&mut self, id: NonZeroU64) -> Result<(), Disconnected> {
        assert_eq!(id.get(), 1);
        let mut m = self.0.borrow_mut();
        m.cancels += 1;
        if m.lost {
            Err(Disconnected)
        } else {
            Ok(())
        }
    }
}

fn fixture() -> (Lane<Fake>, Rc<RefCell<Mailbox>>, Value) {
    let state = Rc::new(RefCell::new(Mailbox {
        accepted: true,
        ..Default::default()
    }));
    // Reuse the producer's exact synthetic request corpus at the consumer seam.
    let requests: Vec<Value> = serde_json::from_str(include_str!(
        "../../computer-use-contract/tests/fixtures/requests.v1.json"
    ))
    .unwrap();
    (Lane::new(Fake(state.clone())), state, requests[1].clone())
}

fn receipt(ok: bool, cancel: bool, unknown: bool) -> Vec<u8> {
    serde_json::to_vec(
        &json!({"protocol_version":1,"ok":ok,"cancelled":cancel,"outcome_unknown":unknown}),
    )
    .unwrap()
}

#[test]
fn rejects_zero_foreign_and_consumed_ids_even_when_backend_reuses_its_number() {
    let (mut lane, m, req) = fixture();
    m.borrow_mut().accepted = false;
    assert_eq!(lane.start(&req).unwrap_err(), Error::NotExecuted);
    m.borrow_mut().accepted = true;
    let first = lane.start(&req).unwrap();
    let (mut other, _, _) = fixture();
    let foreign = other.start(&req).unwrap();
    assert_eq!(lane.poll(&foreign), Err(Error::UnknownOperation));
    assert_eq!(m.borrow().polls, 0);
    m.borrow_mut().receipt = Some(receipt(true, false, false));
    assert_eq!(lane.poll(&first), Ok(Some(Completion::Returned)));
    let _second = lane.start(&req).unwrap();
    assert_eq!(lane.cancel(&first), Err(Error::UnknownOperation));
    assert_eq!(lane.poll(&first), Err(Error::UnknownOperation));
    assert_eq!((m.borrow().frees, m.borrow().cancels), (1, 0));
}

#[test]
fn lost_worker_closes_generation_at_start_poll_cancel_and_idle() {
    for phase in ["start", "poll", "cancel", "notify", "idle"] {
        let (mut lane, m, req) = fixture();
        let token = if matches!(phase, "start" | "idle") {
            None
        } else {
            Some(lane.start(&req).unwrap())
        };
        m.borrow_mut().lost = true;
        let result = match phase {
            "start" => lane.start(&req).map(|_| ()),
            "poll" => lane.poll(token.as_ref().unwrap()).map(|_| ()),
            "cancel" => lane.cancel(token.as_ref().unwrap()),
            _ => lane.disconnected(),
        };
        if phase == "idle" {
            assert_eq!(result, Ok(()));
        } else {
            assert_eq!(result, Err(Error::OutcomeUnknown(Uncertain::LostWorker)));
        }
        assert_eq!(lane.start(&req).unwrap_err(), Error::Closed);
        assert!(m.borrow().starts <= 1);
    }
}

#[test]
fn bad_version_and_damaged_receipts_are_freed_once_and_never_replayed() {
    for (bytes, cause) in [
        (b"{}".to_vec(), Uncertain::InvalidReceipt),
        (
            br#"{"protocol_version":2,"ok":true,"cancelled":false,"outcome_unknown":false}"#
                .to_vec(),
            Uncertain::IncompatibleAbi,
        ),
        (vec![0; 8 * 1024 * 1024 + 1], Uncertain::InvalidReceipt),
        (receipt(true, true, false), Uncertain::InvalidReceipt),
    ] {
        let (mut lane, m, req) = fixture();
        let token = lane.start(&req).unwrap();
        m.borrow_mut().receipt = Some(bytes);
        assert_eq!(lane.poll(&token), Err(Error::OutcomeUnknown(cause)));
        assert_eq!(lane.poll(&token), Err(Error::Closed));
        assert_eq!(m.borrow().frees, 1);
        assert_eq!(lane.start(&req).unwrap_err(), Error::Closed);
    }
}

proptest! {
    #[test]
    fn cancel_holds_noncooperative_lane_until_one_receipt(
        pending in 0usize..32,cancelled in any::<bool>(),post_dispatch in any::<bool>()
    ){
        let (mut lane,m,req)=fixture();let token=lane.start(&req).unwrap();
        lane.cancel(&token).unwrap();lane.cancel(&token).unwrap();
        for _ in 0..pending{
            prop_assert_eq!(lane.poll(&token),Ok(None));
            prop_assert_eq!(lane.start(&req).unwrap_err(),Error::Busy);
            prop_assert_eq!(lane.close(),Err(Error::Busy));
        }
        m.borrow_mut().receipt=Some(receipt(!cancelled,cancelled,post_dispatch));
        let result=lane.poll(&token);
        let expected=if post_dispatch {Err(Error::OutcomeUnknown(Uncertain::Unconfirmed))}
          else if cancelled {Ok(Some(Completion::CancelledBeforeDispatch))}
          else {Err(Error::OutcomeUnknown(Uncertain::LateResultAfterCancel))};
        prop_assert_eq!(result,expected);
        prop_assert_eq!((m.borrow().starts,m.borrow().frees,m.borrow().cancels),(1,1,1));
        prop_assert!(lane.poll(&token).is_err());
        prop_assert_eq!(lane.start(&req).is_ok(),cancelled && !post_dispatch);
    }
}

#[test]
fn c01_client_routes_exact_v1_arguments_to_the_synthetic_lane() {
    use computer_use_contract::{client::Client, serve, Computer, NoRuntime, Reply};
    use std::io::{pipe, BufReader};

    struct TestComputer {
        lane: Lane<Fake>,
        mailbox: Rc<RefCell<Mailbox>>,
    }
    impl Computer for TestComputer {
        fn call(&mut self, arguments: &Value) -> Reply {
            let token = self.lane.start(arguments).unwrap();
            self.mailbox.borrow_mut().receipt = Some(receipt(false, false, false));
            assert_eq!(self.lane.poll(&token), Ok(Some(Completion::Failed)));
            NoRuntime.call(arguments)
        }
    }

    let (read_request, write_request) = pipe().unwrap();
    let (read_reply, write_reply) = pipe().unwrap();
    let server = std::thread::spawn(move || {
        let (lane, mailbox, _) = fixture();
        let handler = TestComputer {
            lane,
            mailbox: mailbox.clone(),
        };
        serve(BufReader::new(read_request), write_reply, handler).unwrap();
        let state = mailbox.borrow();
        (state.requests.clone(), state.frees)
    });
    let requests: Vec<Value> = serde_json::from_str(include_str!(
        "../../computer-use-contract/tests/fixtures/requests.v1.json"
    ))
    .unwrap();
    let mut client = Client::connect(BufReader::new(read_reply), write_request).unwrap();
    let list = client.request("tools/list", json!({})).unwrap();
    assert_eq!(list, json!({"tools":[*computer_use_contract::TOOL]}));
    for request in &requests {
        let reply = client
            .request("tools/call", json!({"name":"computer","arguments":request}))
            .unwrap();
        assert_eq!(reply["structuredContent"]["dispatch"], "not_executed");
    }
    let mut forged = requests[1].clone();
    forged["allow"] = json!(true);
    assert!(client
        .request("tools/call", json!({"name":"computer","arguments":forged}))
        .is_err());
    drop(client);
    let (seen, freed) = server.join().unwrap();
    assert_eq!(freed, 9);
    assert_eq!(seen, requests);
    assert_eq!(
        seen[1],
        json!({"protocol_version":1,"session_id":"sample","observation_id":"sample-obs",
        "target_generation":2,"action":{"type":"click","x":0,"y":39,"button":"left"}})
    );
}
