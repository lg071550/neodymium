use super::*;
use std::collections::VecDeque;
use tokio::task::JoinHandle;

type Peer = Option<axum::Extension<ConnectInfo<SocketAddr>>>;
const WINDOW: usize = 32;
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) async fn orders(State(app): State<App>, conn: Peer, ws: WebSocketUpgrade) -> Response {
    let slot = match app.streams.open(peer(&conn)) {
        Ok(slot) => slot,
        Err(e) => return unavailable(e),
    };
    ws.max_frame_size(MAX_TX_BYTES + 8)
        .max_message_size(MAX_TX_BYTES + 8)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            session(app, conn, socket).await;
        })
}

type Check = JoinHandle<Result<SignedTx, Response>>;
type Receipt = Result<oneshot::Receiver<Value>, Response>;

async fn session(app: App, conn: Peer, mut socket: WebSocket) {
    let mut checks: VecDeque<(u64, Check)> = VecDeque::new();
    let mut receipts: VecDeque<(u64, Receipt)> = VecDeque::new();
    loop {
        tokio::select! {
            biased;
            result = async {
                match &mut receipts.front_mut().unwrap().1 {
                    Ok(rx) => Some(rx.await),
                    Err(_) => None,
                }
            }, if !receipts.is_empty() => {
                let (id, queued) = receipts.pop_front().unwrap();
                let mut frame = Vec::with_capacity(512);
                frame.extend_from_slice(&id.to_le_bytes());
                match result {
                    Some(Ok(value)) => {
                        frame.extend_from_slice(&200u16.to_le_bytes());
                        if serde_json::to_writer(&mut frame, &value).is_err() {return;}
                    }
                    other => {
                        let response = if other.is_none() { queued.err().unwrap() } else {unavailable("core stopped")};
                        frame.extend_from_slice(&response.status().as_u16().to_le_bytes());
                        let Ok(bytes) = axum::body::to_bytes(response.into_body(),MAX_TX_BYTES).await else {return};
                        frame.extend_from_slice(&bytes);
                    }
                }
                if !send(&mut socket,frame).await {return;}
            }
            result = async { (&mut checks.front_mut().unwrap().1).await }, if !checks.is_empty() => {
                let (id,_) = checks.pop_front().unwrap();
                let queued = result.unwrap_or_else(|_| Err(unavailable("verification failed"))).and_then(|tx| {
                    if let Some(r) = account_refusal(&app,tx.body.account,false) {return Err(r);}
                    enqueue(&app, EntryBody::Tx(tx))
                });
                receipts.push_back((id,queued));
            }
            msg = socket.recv(), if receipts.len()+checks.len() < WINDOW => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) if bytes.len() >= 8 => {
                        let id = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                        let refusal = ip_refusal(&app,&conn);
                        let state = app.clone();
                        checks.push_back((id,tokio::spawn(async move {
                            if let Some(r) = refusal {return Err(r);}
                            checked_tx(&state,&bytes[8..]).await
                        })));
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => return,
                }
            }
        }
    }
}

async fn send(socket: &mut WebSocket, frame: Vec<u8>) -> bool {
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, socket.send(Message::Binary(frame.into()))).await,
        Ok(Ok(()))
    )
}

fn levels(snapshot: &crate::core::SnapshotData, market: MarketId) -> Option<Vec<u8>> {
    let row = snapshot.market(market)?;
    let mut out = Vec::with_capacity(192);
    for word in [
        snapshot.seq,
        snapshot.value["tick"].as_u64()?,
        row["mark"].as_u64()?,
        row["index"].as_u64()?,
    ] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    for side in ["bids", "asks"] {
        let levels = row[side].as_array()?;
        for i in 0..5 {
            if let Some(level) = levels.get(i) {
                for k in 0..2 {
                    out.extend_from_slice(&level[k].as_u64()?.to_le_bytes());
                }
            } else {
                out.extend_from_slice(&[0; 16]);
            }
        }
    }
    Some(out)
}

pub(super) async fn book(
    State(app): State<App>,
    conn: Peer,
    Path(market): Path<MarketId>,
    ws: WebSocketUpgrade,
) -> Response {
    let mut updates = app.snapshot.subscribe();
    if updates.borrow().market(market).is_none() {
        return bad("unknown market");
    }
    let slot = match app.streams.open(peer(&conn)) {
        Ok(slot) => slot,
        Err(e) => return unavailable(e),
    };
    ws.max_message_size(1024).on_upgrade(move |mut socket| async move {
        let _slot = slot;
        loop {
            let snap = Arc::clone(&updates.borrow_and_update());
            let Some(frame) = levels(&snap, market) else { return };
            if !send(&mut socket, frame).await {
                return;
            }
            loop {
                tokio::select! {
                    update = updates.changed() => if update.is_ok() {break} else {return},
                    msg = socket.recv() => if !matches!(msg, Some(Ok(Message::Ping(_) | Message::Pong(_)))) {return},
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn five_level_feed_pads_and_limits_the_lit_book() {
        let market = Arc::new(json!({"id":1,"mark":101,"index":102,
            "bids":[[100,9]], "asks":[[102,2],[103,3],[104,4],[105,5],[106,6],[107,7]]}));
        let snap = crate::core::SnapshotData::new_parts(42, None, json!({"tick":77}), vec![market], vec![], None);
        let data = levels(&snap, 1).unwrap();
        let words: Vec<_> = data.as_chunks::<8>().0.iter().map(|v| u64::from_le_bytes(*v)).collect();
        assert_eq!(
            words,
            [
                42, 77, 101, 102, 100, 9, 0, 0, 0, 0, 0, 0, 0, 0, 102, 2, 103, 3, 104, 4, 105, 5, 106, 6
            ]
        );
        assert!(levels(&snap, 2).is_none());
    }
}
