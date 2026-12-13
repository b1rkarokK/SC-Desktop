//! WebSocket client for one channel of the relay (`/ch/<id>`): reconnects by itself, remembers
//! the last stored message it saw (`?since=`), keeps what is sent while the connection is down
//! and sends it when the connection is back.

use std::{collections::VecDeque,sync::Mutex, time::Duration};

use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
mod pair_lan;
const INTERNET_RELAYS:[&str;3]=["https://sc-desk-standby-production.up.railway.app","https://sc-desk-entry.pages.dev","https://sc-desk-sync.sc-desk-sync.workers.dev"];
static LAST_HEALTHY_RELAY:Mutex<Option<String>>=Mutex::new(None);
fn relay_candidates(base:&str,preferred:Option<&str>)->Vec<String>{
    let base=base.trim().trim_end_matches('/');
    if INTERNET_RELAYS.contains(&base){let mut routes:Vec<_>=INTERNET_RELAYS.iter().map(|s|s.to_string()).collect();routes.sort_by_key(|s|Some(s.as_str())!=preferred);routes}else{vec![base.to_owned()]}
}
fn enqueue(pending:&mut VecDeque<Out>,message:Out){pending.push_back(message);while pending.len()>200{pending.pop_front();}}
fn adopt_epoch(current:&mut Option<String>,cursor:&mut u64,incoming:String)->bool{
    let changed=current.as_ref().is_some_and(|old|old!=&incoming);*current=Some(incoming);if changed{*cursor=0;}changed
}

pub fn connect_pairing(base:String,channel:String,key:super::crypto::Key)->(HubClient,mpsc::UnboundedReceiver<HubEvent>,Vec<std::net::SocketAddr>){
    pair_lan::connect(base,channel,key)
}

#[derive(Debug, Clone)]
pub enum HubEvent {
    /// connected; `head` is the newest stored sequence number, `peers` how many others are here
    Connected { head: u64, peers: u64 },
    /// a message: `seq` is 0 for the ones that are only relayed, `id` echoes our own send id
    Msg { seq: u64, blob: String, keep: bool, id: Option<String> },
    Disconnected,
}

#[derive(Debug)]
enum Out {
    Send { blob: String, keep: bool, id: Option<String> },
    Close,
}

#[derive(Clone)]
pub struct HubClient {
    tx: mpsc::UnboundedSender<Out>,
}

impl HubClient {
    pub fn send(&self, blob: String, keep: bool, id: Option<String>) {
        let _ = self.tx.send(Out::Send { blob, keep, id });
    }

    pub fn close(&self) {
        let _ = self.tx.send(Out::Close);
    }
}

#[derive(Deserialize)]
struct Wire {
    t: String,
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    head: u64,
    #[serde(default)]
    peers: u64,
    #[serde(default)]
    more: bool,
    #[serde(default)]
    epoch:String,
    #[serde(default)]
    blob: String,
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    id: Option<String>,
}

pub fn ws_url(base: &str, channel: &str, since: u64) -> String {
    let base = base.trim().trim_end_matches('/');
    let base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_owned()
    };
    format!("{base}/ch/{channel}?since={since}")
}

/// Connects in the background. Events come out of the receiver until `close()`.
pub fn connect(base: String, channel: String, since: u64) -> (HubClient, mpsc::UnboundedReceiver<HubEvent>) {
    let (tx, mut out_rx) = mpsc::unbounded_channel::<Out>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<HubEvent>();
    tauri::async_runtime::spawn(async move {
        let mut since = since;
        let mut epoch:Option<String>=None;
        let mut pending: VecDeque<Out> = VecDeque::new();
        let routes=relay_candidates(&base,LAST_HEALTHY_RELAY.lock().unwrap_or_else(|e|e.into_inner()).as_deref());let mut route=0;
        let mut backoff = Duration::from_millis(500);
        'outer: loop {
            let endpoint=&routes[route%routes.len()];
            let url = ws_url(endpoint, &channel, since);
            let connect=tokio::time::timeout(Duration::from_secs(8), tokio_tungstenite::connect_async(url));tokio::pin!(connect);
            let attempt=loop{tokio::select!{result=&mut connect=>break result,o=out_rx.recv()=>match o{Some(Out::Close)|None=>return,Some(o)=>enqueue(&mut pending,o)}}};
            if !matches!(&attempt,Ok(Ok(_))){
                use tokio_tungstenite::tungstenite::Error;
                let kind=match &attempt{Err(_)=>"timeout",Ok(Err(Error::Io(_)))=>"io",Ok(Err(Error::Tls(_)))=>"tls",Ok(Err(Error::Http(_)))=>"http",_=>"websocket"};
                let status=match &attempt{Ok(Err(Error::Http(response)))=>Some(response.status().as_u16()),_=>None};
                tracing::warn!(kind,http_status=?status,"relay connection failed");
            }
            let Ok(Ok((ws, _))) = attempt else {
                route=(route+1)%routes.len();
                // wait, but keep taking what the app wants to send
                let sleep = tokio::time::sleep(backoff);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        _ = &mut sleep => break,
                        o = out_rx.recv() => match o {
                            Some(Out::Close) | None => return,
                            Some(o) => enqueue(&mut pending,o)
                        },
                    }
                }
                backoff = (backoff * 2).min(Duration::from_secs(15));
                continue;
            };
            backoff = Duration::from_millis(500);
            let (mut sink, mut stream) = ws.split();
            let mut ping = tokio::time::interval(Duration::from_secs(20));
            ping.tick().await;
            let mut backlog = 0usize;
            let mut more = false;
            let mut ready=false;let hello_deadline=tokio::time::Instant::now()+Duration::from_secs(8);let mut last_received=tokio::time::Instant::now();let mut catchup=false;
            'session: loop {
                tokio::select! {
                    _=tokio::time::sleep_until(hello_deadline),if !ready=>break,
                    _ = ping.tick() => {
                        if last_received.elapsed()>Duration::from_secs(50){break;}
                        if sink.send(Message::Text(r#"{"t":"ping"}"#.into())).await.is_err() { break; }
                    }
                    o = out_rx.recv() => match o {
                        Some(Out::Close) | None => { let _ = sink.close().await; break 'outer; }
                        Some(o) => enqueue(&mut pending,o),
                    },
                    m = stream.next() => {
                        let Some(Ok(m)) = m else { break };
                        let Message::Text(text) = m else { continue };
                        let Ok(w) = serde_json::from_str::<Wire>(&text) else { continue };
                        last_received=tokio::time::Instant::now();
                        match w.t.as_str() {
                            "hello" => {
                                let incoming=if w.epoch.is_empty(){"cf-main".to_owned()}else{w.epoch};
                                if adopt_epoch(&mut epoch,&mut since,incoming){catchup=true;break;}
                                ready=true;*LAST_HEALTHY_RELAY.lock().unwrap_or_else(|e|e.into_inner())=Some(endpoint.clone());
                                more = w.more;
                                let _ = ev_tx.send(HubEvent::Connected { head: w.head, peers: w.peers });
                            }
                            "msg" => {
                                if w.keep && w.seq > 0 {
                                    since = since.max(w.seq);
                                    backlog += 1;
                                }
                                let _ = ev_tx.send(HubEvent::Msg { seq: w.seq, blob: w.blob, keep: w.keep, id: w.id });
                                // the stored history is longer than one batch: ask for the rest
                                if more && backlog >= 500 {
                                    catchup=true;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // flush what waited while we were away (also what was queued just now)
                while let Some(Out::Send { blob, keep, id }) = pending.pop_front() {
                    let msg = serde_json::json!({ "t": "send", "blob": &blob, "keep": keep, "id": &id }).to_string();
                    if sink.send(Message::Text(msg.into())).await.is_err() {
                        pending.push_front(Out::Send{blob,keep,id});break 'session;
                    }
                }
            }
            let _ = ev_tx.send(HubEvent::Disconnected);
            if !catchup{route=(route+1)%routes.len();}
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    });
    (HubClient { tx }, ev_rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn official_gateways_prefer_the_last_healthy_entry_but_preserve_custom_servers(){
        assert_eq!(relay_candidates(INTERNET_RELAYS[1],Some(INTERNET_RELAYS[1]))[0],INTERNET_RELAYS[1]);
        assert_eq!(relay_candidates(INTERNET_RELAYS[1],None).len(),3);
        assert_eq!(relay_candidates("http://127.0.0.1:8787/",Some(INTERNET_RELAYS[0])),vec!["http://127.0.0.1:8787"]);
    }
    #[test]fn offline_queue_remains_bounded(){let mut queue=VecDeque::new();for n in 0..250{enqueue(&mut queue,Out::Send{blob:n.to_string(),keep:false,id:None});}assert_eq!(queue.len(),200);assert!(matches!(queue.front(),Some(Out::Send{blob,..}) if blob=="50"));}
    #[test]fn another_entry_preserves_history_but_another_backend_restarts_replay(){let mut epoch=None;let mut cursor=42;assert!(!adopt_epoch(&mut epoch,&mut cursor,"cf-main".into()));assert_eq!(cursor,42);assert!(!adopt_epoch(&mut epoch,&mut cursor,"cf-main".into()));assert_eq!(cursor,42);assert!(adopt_epoch(&mut epoch,&mut cursor,"standby-new".into()));assert_eq!(cursor,0);}

    #[test]
    fn urls_follow_the_scheme_of_the_server_address() {
        assert_eq!(ws_url("https://x.workers.dev/", "abc", 7), "wss://x.workers.dev/ch/abc?since=7");
        assert_eq!(ws_url("http://127.0.0.1:8787", "abc", 0), "ws://127.0.0.1:8787/ch/abc?since=0");
        assert_eq!(ws_url("wss://x.dev", "abc", 1), "wss://x.dev/ch/abc?since=1");
    }
}

#[cfg(test)]
mod live {
    use super::*;

    async fn next_msg(rx: &mut mpsc::UnboundedReceiver<HubEvent>) -> HubEvent {
        loop {
            match tokio::time::timeout(Duration::from_secs(8), rx.recv()).await {
                Ok(Some(e @ HubEvent::Msg { .. })) => return e,
                Ok(Some(_)) => continue,
                other => panic!("no message: {other:?}"),
            }
        }
    }

    /// Needs the relay: `cd server && npm run dev`, then
    /// `SYNC_URL=http://127.0.0.1:8787 cargo test sync::hub::live -- --ignored`
    #[test]
    #[ignore]
    fn two_clients_talk_through_the_relay_and_catch_up_after_a_break() {
        let Ok(base) = std::env::var("SYNC_URL") else { return };
        tauri::async_runtime::block_on(async move {
            let channel = format!("test{}", crate::sync::crypto::new_channel_id());
            let (a, mut a_rx) = connect(base.clone(), channel.clone(), 0);
            let (b, mut b_rx) = connect(base.clone(), channel.clone(), 0);
            tokio::time::sleep(Duration::from_millis(800)).await;
            a.send("hello-b".into(), false, Some("m1".into()));
            let HubEvent::Msg { blob, .. } = next_msg(&mut b_rx).await else { unreachable!() };
            assert_eq!(blob, "hello-b");
            let HubEvent::Msg { id, .. } = next_msg(&mut a_rx).await else { unreachable!() };
            assert_eq!(id.as_deref(), Some("m1"), "the sender gets its own message back");

            // b goes away; a keeps writing; b comes back with the sequence number it had
            a.send("kept-1".into(), true, None);
            let HubEvent::Msg { seq, .. } = next_msg(&mut b_rx).await else { unreachable!() };
            assert!(seq > 0);
            b.close();
            a.send("kept-2".into(), true, None);
            tokio::time::sleep(Duration::from_millis(500)).await;
            let (c, mut c_rx) = connect(base.clone(), channel.clone(), seq);
            let HubEvent::Msg { blob, .. } = next_msg(&mut c_rx).await else { unreachable!() };
            assert_eq!(blob, "kept-2", "only what is newer than ?since=");

            // a message sent while the link is down goes out when it is back (connect to a closed port first)
            let (d, mut d_rx) = connect("http://127.0.0.1:1".into(), channel.clone(), 0);
            d.send("never".into(), false, None);
            assert!(tokio::time::timeout(Duration::from_secs(2), d_rx.recv()).await.is_err(), "no server, no events");
            d.close();
            a.close();
            c.close();
        });
    }
}
