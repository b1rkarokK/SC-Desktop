//! Search across independent catalogs; a failed provider does not hide working results.
use tauri::State;
use crate::{state::AppState,models::{SearchAll,SearchPage,TrackDto,UserDto,PlaylistDto},error::{AppError,AppResult}};
fn provider(p:Option<&str>)->AppResult<&str> {match p {None|Some("all")=>Ok("all"),Some("soundcloud")=>Ok("soundcloud"),Some("audius")=>Ok("audius"),Some("archive")=>Ok("archive"),Some("yandex")=>Ok("yandex"),_=>Err(AppError::Config("Неизвестный источник поиска".into()))}}
fn mixed(a:Vec<TrackDto>,b:Vec<TrackDto>)->Vec<TrackDto> {
    let mut out=Vec::new();let mut a=a.into_iter();let mut b=b.into_iter();
    loop {let x=a.next();let y=b.next();if x.is_none()&&y.is_none(){break;}out.extend(x);out.extend(y);}
    out
}
async fn sc_tracks(state:&AppState,q:&str,offset:u32)->AppResult<(Vec<TrackDto>,bool)> {
    let (tracks,next)=state.sc()?.search_tracks(q,offset).await?;
    let dtos=tracks.iter().map(TrackDto::from).collect();state.db.upsert_tracks(tracks).await?;Ok((dtos,next.is_some()))
}
#[tauri::command]
pub async fn search_tracks(state:State<'_,AppState>,query:String,offset:u32,provider_name:Option<String>)->AppResult<SearchPage> {
    let p=provider(provider_name.as_deref())?;let q=query.trim();
    if q.is_empty(){return Ok(SearchPage{tracks:vec![],next_offset:None});}
    let (a,b)=futures::join!(async{if p=="audius"||p=="archive"||p=="yandex" {Ok((vec![],false))}else{sc_tracks(&state,q,offset).await}},async{if p=="soundcloud" {Ok((vec![],false))}else{crate::catalog::search_for(&state,q,offset,p).await}});
    if p=="soundcloud" {let (tracks,more)=a?;return Ok(SearchPage{tracks,next_offset:more.then_some(offset.saturating_add(50))});}
    if p=="audius"||p=="archive"||p=="yandex" {let (tracks,more)=b?;return Ok(SearchPage{tracks,next_offset:more.then_some(offset.saturating_add(50))});}
    if a.is_err()&&b.is_err(){return Err(a.unwrap_err());}
    let (a,more_a)=a.unwrap_or_default();let (b,more_b)=b.unwrap_or_default();
    Ok(SearchPage{tracks:mixed(a,b),next_offset:(more_a||more_b).then_some(offset.saturating_add(50))})
}
#[tauri::command]
pub async fn search_all(state:State<'_,AppState>,query:String,provider_name:Option<String>)->AppResult<SearchAll> {
    let p=provider(provider_name.as_deref())?;let q=query.trim();
    if q.is_empty(){return Ok(SearchAll{tracks:vec![],users:vec![],playlists:vec![]});}
    let sc=async {
        let sc=state.sc()?;
        let (tracks,users,playlists)=futures::join!(sc.search_tracks(q,0),sc.search_users(q,6),sc.search_playlists(q,6));
        let (tracks,_)=tracks?;let dtos=tracks.iter().map(TrackDto::from).collect();state.db.upsert_tracks(tracks).await?;
        Ok::<_,AppError>((dtos,users.unwrap_or_default().iter().map(UserDto::from).collect(),playlists.unwrap_or_default().iter().map(PlaylistDto::from).collect()))
    };
    let (a,b)=futures::join!(async{if p=="audius"||p=="archive"||p=="yandex" {Ok((vec![],vec![],vec![]))}else{sc.await}},async{if p=="soundcloud" {Ok((vec![],false))}else{crate::catalog::search_for(&state,q,0,p).await}});
    if p=="soundcloud" {let (tracks,users,playlists)=a?;return Ok(SearchAll{tracks,users,playlists});}
    if p=="audius"||p=="archive"||p=="yandex" {return Ok(SearchAll{tracks:b?.0,users:vec![],playlists:vec![]});}
    if a.is_err()&&b.is_err(){return Err(a.unwrap_err());}
    let (tracks,users,playlists)=a.unwrap_or_default();Ok(SearchAll{tracks:mixed(tracks,b.unwrap_or_default().0),users,playlists})
}
