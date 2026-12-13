//! Short-lived LAN fallback for QR pairing. Every frame retains the QR's
//! XChaCha20-Poly1305 authentication; account approval stays in Devices.
use super::{HubClient,HubEvent,Out};
use crate::sync::crypto::{self,Key};
use std::{net::{IpAddr,Ipv4Addr,SocketAddr},time::Duration};
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader},sync::{broadcast,mpsc,watch}};
const MAX_FRAME:usize=64*1024;
fn private(ip:Ipv4Addr)->bool{ip.is_private()||ip.is_loopback()}
fn addresses(port:u16)->Vec<SocketAddr>{
    let mut ips=Vec::new();
    #[cfg(windows)]{
        use std::os::windows::process::CommandExt;
        if let Ok(out)=std::process::Command::new("powershell.exe").args(["-NoProfile","-Command","Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue | Where-Object {$_.AddressState -eq 'Preferred'} | Select-Object -ExpandProperty IPAddress"]).creation_flags(0x08000000).output(){
            ips.extend(String::from_utf8_lossy(&out.stdout).lines().filter_map(|s|s.trim().parse::<Ipv4Addr>().ok()).filter(|ip|ip.is_private()));
        }
    }
    if ips.is_empty(){if let Ok(socket)=std::net::UdpSocket::bind("0.0.0.0:0"){if socket.connect("192.168.0.1:9").is_ok(){if let Ok(SocketAddr::V4(a))=socket.local_addr(){if a.ip().is_private(){ips.push(*a.ip());}}}}}
    ips.sort_by_key(|ip|(!ip.to_string().starts_with("192.168."),*ip));ips.dedup();
    ips.into_iter().take(4).map(|ip|SocketAddr::new(IpAddr::V4(ip),port)).collect()
}
pub(super) fn connect(base:String,channel:String,key:Key)->(HubClient,mpsc::UnboundedReceiver<HubEvent>,Vec<SocketAddr>){
    let (remote,mut events)=super::connect(base,channel.clone(),0);
    let listener=match std::net::TcpListener::bind("0.0.0.0:0"){Ok(l)=>l,Err(_)=>return(remote,events,vec![])};
    if listener.set_nonblocking(true).is_err(){return(remote,events,vec![])}
    let endpoints=addresses(listener.local_addr().map_or(0,|a|a.port()));
    let (tx,mut commands)=mpsc::unbounded_channel();let (ev_tx,ev_rx)=mpsc::unbounded_channel();
    tauri::async_runtime::spawn(async move{
        let Ok(listener)=tokio::net::TcpListener::from_std(listener)else{remote.close();return};
        let (fanout,_)=broadcast::channel::<String>(16);let (stop,stopped)=watch::channel(false);
        let permits=std::sync::Arc::new(tokio::sync::Semaphore::new(4));
        let deadline=tokio::time::sleep(Duration::from_secs(300));tokio::pin!(deadline);let mut remote_open=true;
        loop{tokio::select!{
            _=&mut deadline=>break,
            command=commands.recv()=>match command{
                Some(Out::Send{blob,keep,id})=>{remote.send(blob.clone(),keep,id);let _=fanout.send(blob);},
                _=>break,
            },
            event=events.recv(),if remote_open=>if let Some(event)=event{let _=ev_tx.send(event);}else{remote_open=false;},
            accepted=listener.accept()=>if let Ok((socket,peer))=accepted{
                if !matches!(peer.ip(),IpAddr::V4(ip) if private(ip)){continue;}
                let Ok(permit)=permits.clone().try_acquire_owned()else{continue};
                let outgoing=fanout.subscribe();let stopped=stopped.clone();let events=ev_tx.clone();let channel=channel.clone();
                tauri::async_runtime::spawn(async move{let _permit=permit;let _=serve(socket,key,channel,outgoing,stopped,events).await;});
            }
        }}
        let _=stop.send(true);remote.close();
    });
    (HubClient{tx},ev_rx,endpoints)
}
async fn frame<R:tokio::io::AsyncBufRead+Unpin>(reader:&mut R,bytes:&mut Vec<u8>)->std::io::Result<String>{
    if bytes.len()>MAX_FRAME{return Err(std::io::ErrorKind::InvalidData.into());}
    (&mut *reader).take((MAX_FRAME+1-bytes.len()) as u64).read_until(b'\n',bytes).await?;
    if bytes.len()>MAX_FRAME||bytes.last()!=Some(&b'\n'){return Err(std::io::ErrorKind::InvalidData.into());}
    bytes.pop();String::from_utf8(std::mem::take(bytes)).map_err(|_|std::io::ErrorKind::InvalidData.into())
}
async fn serve(socket:tokio::net::TcpStream,key:Key,channel:String,mut outgoing:broadcast::Receiver<String>,mut stopped:watch::Receiver<bool>,events:mpsc::UnboundedSender<HubEvent>)->std::io::Result<()>{
    socket.set_nodelay(true)?;let (read,mut write)=socket.into_split();let mut reader=BufReader::new(read);let mut pending=Vec::new();let mut authenticated=false;let mut received=0;
    loop{tokio::select!{
        _=stopped.changed()=>return Ok(()),
        incoming=tokio::time::timeout(Duration::from_secs(15),frame(&mut reader,&mut pending))=>{
            let blob=incoming.map_err(|_|std::io::ErrorKind::TimedOut)??;
            let plain=crypto::open(&key,&channel,&blob).ok_or(std::io::ErrorKind::PermissionDenied)?;
            let value:serde_json::Value=serde_json::from_slice(&plain).map_err(|_|std::io::ErrorKind::InvalidData)?;
            if !matches!(value["t"].as_str(),Some("hello"|"account"|"paired")){return Err(std::io::ErrorKind::InvalidData.into());}
            received+=1;if received>120{return Err(std::io::ErrorKind::InvalidData.into());}
            authenticated=true;let _=events.send(HubEvent::Msg{seq:0,blob,keep:false,id:None});
        },
        reply=outgoing.recv()=>if let Ok(blob)=reply{
            if authenticated{tokio::time::timeout(Duration::from_secs(5),async{write.write_all(blob.as_bytes()).await?;write.write_all(b"\n").await}).await.map_err(|_|std::io::ErrorKind::TimedOut)??;}
        }else{return Ok(());}
    }}
}
#[cfg(test)]mod tests{
    use super::*;
    #[tokio::test]async fn oversized_or_unterminated_lan_frames_are_rejected(){
        assert!(frame(&mut BufReader::new(&b"no-newline"[..]),&mut vec![]).await.is_err());
        let big=vec![b'x';MAX_FRAME+2];assert!(frame(&mut BufReader::new(big.as_slice()),&mut vec![]).await.is_err());
        assert_eq!(frame(&mut BufReader::new(&b"ciphertext\n"[..]),&mut vec![]).await.unwrap(),"ciphertext");
    }
    #[tokio::test]async fn unauthenticated_lan_client_cannot_reach_the_pairing_handler(){
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let addr=listener.local_addr().unwrap();
        let (events,mut rx)=mpsc::unbounded_channel();let (out,_)=broadcast::channel(16);let (_stop,stopped)=watch::channel(false);
        let server=tokio::spawn(async move{let (socket,_)=listener.accept().await.unwrap();serve(socket,[7;32],"test-channel".into(),out.subscribe(),stopped,events).await});
        let mut client=tokio::net::TcpStream::connect(addr).await.unwrap();client.write_all(b"not-authenticated\n").await.unwrap();
        assert!(server.await.unwrap().is_err());assert!(rx.try_recv().is_err());
    }
    #[tokio::test]async fn authenticated_lan_pairing_round_trip_preserves_sealed_messages(){
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let addr=listener.local_addr().unwrap();
        let (events,mut rx)=mpsc::unbounded_channel();let (out,_)=broadcast::channel(16);let outgoing=out.subscribe();let (stop,stopped)=watch::channel(false);
        let server=tokio::spawn(async move{let (socket,_)=listener.accept().await.unwrap();serve(socket,[7;32],"test-channel".into(),outgoing,stopped,events).await});
        let mut client=tokio::net::TcpStream::connect(addr).await.unwrap();let hello=crypto::seal(&[7;32],"test-channel",br#"{"t":"hello","dev":"test"}"#);
        client.write_all(format!("{hello}\n").as_bytes()).await.unwrap();
        let event=tokio::time::timeout(Duration::from_secs(2),rx.recv()).await.unwrap().unwrap();assert!(matches!(event,HubEvent::Msg{blob,..} if blob==hello));
        let reply=crypto::seal(&[7;32],"test-channel",br#"{"t":"pending","phone":"test"}"#);out.send(reply.clone()).unwrap();
        let received=tokio::time::timeout(Duration::from_secs(2),frame(&mut BufReader::new(client),&mut vec![])).await.unwrap().unwrap();assert_eq!(received,reply);
        stop.send(true).unwrap();assert!(server.await.unwrap().is_ok());
    }
    #[tokio::test]async fn cancelling_a_partial_read_preserves_the_next_frame(){
        let (mut writer,reader)=tokio::io::duplex(128);let mut reader=BufReader::new(reader);let mut pending=vec![];
        writer.write_all(b"part").await.unwrap();assert!(tokio::time::timeout(Duration::from_millis(10),frame(&mut reader,&mut pending)).await.is_err());
        writer.write_all(b"ial\n").await.unwrap();assert_eq!(frame(&mut reader,&mut pending).await.unwrap(),"partial");
    }
}
