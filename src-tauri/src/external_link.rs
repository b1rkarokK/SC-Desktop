//! Explicit destinations opened by the desktop UI, separate from audio transports.
pub fn allowed(url:&url::Url)->bool {
    if url.scheme()!="https"||!url.username().is_empty()||url.password().is_some()||url.port_or_known_default()!=Some(443){return false;}
    let Some(host)=url.host_str() else{return false;};
    if ["genius.com","soundcloud.com","discord.com"].iter().any(|d|host==*d||host.ends_with(&format!(".{d}"))){return true;}
    if ["ya.ru","oauth.yandex.ru","oauth.yandex.com"].contains(&host){return matches!(url.path(),"/device"|"/device/")&&url.query().is_none()&&url.fragment().is_none();}
    host=="music.yandex.ru"&&["/track/","/album/","/artist/"].iter().any(|p|url.path().starts_with(p))
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn ordinary_music_pages_and_exact_device_login_are_allowed(){
        for raw in ["https://ya.ru/device","https://oauth.yandex.ru/device","https://oauth.yandex.com/device","https://music.yandex.ru/album/123/track/456","https://soundcloud.com/artist/track","https://genius.com/artist-lyrics","https://discord.com/invite/abc"]{assert!(allowed(&url::Url::parse(raw).unwrap()),"{raw}");}
    }
    #[test]fn a_login_button_cannot_open_an_arbitrary_destination(){
        for raw in ["http://ya.ru/device","https://ya.ru.evil.example/device","https://evil.example/device","https://user:pass@ya.ru/device","https://ya.ru:8443/device","https://ya.ru/redirect","https://ya.ru/device?retpath=https://evil.example","https://oauth.yandex.ru/authorize","https://music.yandex.ru/redirect"]{assert!(!allowed(&url::Url::parse(raw).unwrap()),"{raw}");}
    }
}
