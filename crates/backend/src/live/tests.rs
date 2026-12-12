use super::*;

fn fixture() -> (
    Backend,
    watch::Sender<Option<Advertised>>,
    mpsc::UnboundedReceiver<Request>,
) {
    let (requests, requested) = mpsc::unbounded_channel();
    let (live, sessions) = watch::channel(None);
    (Backend { requests, sessions }, live, requested)
}

fn advertise(live: &watch::Sender<Option<Advertised>>) {
    live.send_replace(Some(Advertised {
        id: Arc::new(()),
        environment: None,
    }));
}

#[tokio::test]
async fn reconnect_interrupts_an_old_call_and_the_replacement_has_a_new_identity() {
    let (backend, live, mut requested) = fixture();
    advertise(&live);
    let old = backend.session().unwrap();
    let call = tokio::spawn({
        let old = old.clone();
        async move { old.call::<_, String>("server.getSettings", ()).await }
    });
    let Some(Request::CallOn(expected, _withheld_reply)) = requested.recv().await else {
        panic!("expected a request tied to the initial socket");
    };
    assert!(Arc::ptr_eq(&expected, &old.advertised.id));

    live.send_replace(None);
    advertise(&live);
    let replacement = backend.session().unwrap();
    assert!(!replacement.same_connection(&old));
    assert!(!old.is_connected());
    assert!(replacement.is_connected());
    assert_eq!(call.await.unwrap(), Err(RpcError::Interrupted));
}

#[tokio::test]
async fn the_same_method_on_two_backends_uses_only_the_selected_backends_queue() {
    let (a, a_live, mut a_requests) = fixture();
    let (b, b_live, mut b_requests) = fixture();
    advertise(&a_live);
    advertise(&b_live);
    let a = a.session().unwrap();
    let b = b.session().unwrap();
    let selected = b.clone();
    let call = tokio::spawn(async move {
        selected
            .call::<_, String>("server.updateSettings", "fixture-model")
            .await
    });
    let Some(Request::CallOn(expected, held_reply)) = b_requests.recv().await else {
        panic!("expected a request on the selected server");
    };
    assert!(Arc::ptr_eq(&expected, &b.advertised.id));
    assert!(!Arc::ptr_eq(&expected, &a.advertised.id));
    assert!(a_requests.try_recv().is_err());
    drop(held_reply);
    assert_eq!(call.await.unwrap(), Err(RpcError::Interrupted));
}
