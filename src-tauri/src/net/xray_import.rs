//! Import ordinary, user-exported Xray configurations. Only independent proxy
//! outbounds and explicit remote SOCKS detours are converted; TUN and application
//! routing rules stay out. A localhost helper would depend on Happ, so is rejected.
use serde_json::Value;
use url::Url;

pub(super) fn links(body: &str) -> Option<Vec<(String, String)>> {
    let doc: Value = serde_json::from_str(body).ok()?;
    let configs: Vec<&Value> = match doc.as_array() {
        Some(configs) => configs.iter().collect(),
        None => vec![&doc],
    };
    let mut result = Vec::new();
    for config in configs {
        let Some(outbounds) = config["outbounds"].as_array() else { continue };
        let name = config["remarks"].as_str().filter(|s| !s.is_empty()).unwrap_or("Happ");
        for outbound in outbounds {
            let chained = chain(outbound, outbounds);
            if let Some(link) = chained.clone().or_else(|| convert(outbound)) {
                if !result.iter().any(|(_, existing)| existing == &link) {
                    result.push((if chained.is_some() { format!("{name} · цепочка") } else { name.to_owned() }, link));
                }
            }
        }
    }
    (!result.is_empty()).then_some(result)
}

fn chain(o: &Value, outbounds: &[Value]) -> Option<String> {
    let options = o["streamSettings"]["sockopt"].as_object()?;
    if options.len() != 1 || o.get("proxySettings").is_some() { return None }
    let tag = options.get("dialerProxy")?.as_str()?;
    let matches: Vec<_> = outbounds.iter().filter(|v| v["tag"].as_str() == Some(tag)).collect();
    if matches.len() != 1 { return None }
    let helper = matches[0];
    if helper["protocol"] != "socks" || helper.get("proxySettings").is_some()
        || helper.get("streamSettings").is_some() { return None }
    let endpoints = helper["settings"]["servers"].as_array()?;
    if endpoints.len() != 1 { return None }
    let endpoint = &endpoints[0];
    let address = endpoint["address"].as_str()?;
    let host = address.trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified()) { return None }
    let port = u16::try_from(endpoint["port"].as_u64()?).ok().filter(|p| *p != 0)?;
    let mut socks = serde_json::json!({"type":"socks","tag":"scdesk-upstream","server":host,"server_port":port,"version":"5"});
    if let Some(users) = endpoint["users"].as_array() {
        if users.len() != 1 { return None }
        socks["username"] = Value::String(users[0]["user"].as_str()?.to_owned());
        socks["password"] = Value::String(users[0]["pass"].as_str()?.to_owned());
    }
    let mut standalone = o.clone();
    standalone["streamSettings"].as_object_mut()?.remove("sockopt");
    let mut primary = super::vpn::outbound(&convert(&standalone)?)?;
    primary["detour"] = Value::String("scdesk-upstream".into());
    Some(format!("sb:{}", serde_json::json!({"_scdesk_outbounds":[primary,socks]})))
}

fn convert(o: &Value) -> Option<String> {
    // Dropping a detour or custom dialling option could silently change the route.
    if o.get("proxySettings").is_some() || o["streamSettings"].get("sockopt").is_some() {
        return None;
    }
    let protocol = o["protocol"].as_str()?;
    let endpoint;
    let user;
    match protocol {
        "vless" => {
            let endpoints = o["settings"]["vnext"].as_array()?;
            if endpoints.len() != 1 { return None }
            endpoint = &endpoints[0];
            let users = endpoint["users"].as_array()?;
            if users.len() != 1 { return None }
            user = &users[0];
            if user["encryption"].as_str().is_some_and(|v| v != "none" && !v.is_empty()) { return None }
        }
        "trojan" => {
            let endpoints = o["settings"]["servers"].as_array()?;
            if endpoints.len() != 1 { return None }
            endpoint = &endpoints[0];
            user = endpoint;
        }
        _ => return None,
    }
    let address = endpoint["address"].as_str()?.trim_matches(['[', ']']);
    if address.is_empty() { return None }
    let port = u16::try_from(endpoint["port"].as_u64()?).ok().filter(|p| *p != 0)?;
    let mut url = Url::parse(&format!("{protocol}://example.invalid" )).ok()?;
    // set_host expects brackets for an IPv6 literal.
    let host = if address.contains(':') { format!("[{address}]") } else { address.to_owned() };
    url.set_host(Some(&host)).ok()?;
    url.set_port(Some(port)).ok()?;
    let credential = user[if protocol == "vless" { "id" } else { "password" }].as_str()?;
    if credential.is_empty() { return None }
    url.set_username(credential).ok()?;
    let stream = &o["streamSettings"];
    let mut query = url.query_pairs_mut();
    if let Some(flow) = user["flow"].as_str().filter(|s| !s.is_empty()) { query.append_pair("flow", flow); }
    match stream["network"].as_str().unwrap_or("tcp") {
        "tcp" | "raw" => {
            if stream["tcpSettings"]["header"]["type"].as_str().is_some_and(|h| h != "none") { return None }
            query.append_pair("type", "tcp");
        }
        "ws" => {
            query.append_pair("type", "ws");
            for (key, value) in [("path", &stream["wsSettings"]["path"]), ("host", &stream["wsSettings"]["headers"]["Host"])] {
                if let Some(value) = value.as_str() { query.append_pair(key, value); }
            }
        }
        "grpc" => {
            if stream["grpcSettings"]["multiMode"].as_bool() == Some(true) { return None }
            query.append_pair("type", "grpc");
            if let Some(service) = stream["grpcSettings"]["serviceName"].as_str() { query.append_pair("serviceName", service); }
        }
        _ => return None,
    }
    match stream["security"].as_str().unwrap_or("none") {
        "none" | "" => {}
        security @ ("tls" | "reality") => {
            let settings = &stream[if security == "tls" { "tlsSettings" } else { "realitySettings" }];
            // Never silently ignore a request to disable certificate validation.
            if settings["allowInsecure"].as_bool() == Some(true) { return None }
            query.append_pair("security", security);
            for (key, field) in [("sni", "serverName"), ("fp", "fingerprint")] {
                if let Some(value) = settings[field].as_str() { query.append_pair(key, value); }
            }
            if security == "reality" {
                query.append_pair("pbk", settings["publicKey"].as_str().filter(|v| !v.is_empty())?);
                if let Some(value) = settings["shortId"].as_str() { query.append_pair("sid", value); }
            }
            if let Some(alpn) = settings["alpn"].as_array() {
                let values: Option<Vec<&str>> = alpn.iter().map(Value::as_str).collect();
                query.append_pair("alpn", &values?.join(","));
            }
        }
        _ => return None,
    }
    drop(query);
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn primary() -> Value {
        json!({"protocol":"vless","settings":{"vnext":[{"address":"server.example","port":443,
            "users":[{"id":"11111111-2222-3333-4444-555555555555","encryption":"none","flow":"xtls-rprx-vision"}]}]},
            "streamSettings":{"network":"tcp","security":"reality","realitySettings":{
                "publicKey":"KEY","serverName":"sni.example","shortId":"ab","fingerprint":"chrome"}}})
    }

    #[test]
    fn happ_export_keeps_primary_and_excludes_helpers_and_chains() {
        let direct = primary();
        let mut chained = direct.clone();
        chained["streamSettings"]["sockopt"] = json!({"dialerProxy":"remote-socks"});
        let body = json!({"remarks":"NL TCP","outbounds":[direct,chained,{"protocol":"freedom"},
            {"protocol":"blackhole"},{"protocol":"socks","settings":{"servers":[{"address":"remote.example","port":1080}]}}]});
        let pairs = links(&body.to_string()).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0, "NL TCP");
        let converted = super::super::vpn::outbound(&pairs[0].1).unwrap();
        assert_eq!(converted["tls"]["reality"]["public_key"], "KEY");
        assert_eq!(converted["flow"], "xtls-rprx-vision");
        assert_eq!(converted["server"], "server.example");
    }

    #[test]
    fn rejects_unsupported_transport_and_required_extensions() {
        for network in ["xhttp", "splithttp", "kcp"] {
            let mut value = primary(); value["streamSettings"]["network"] = json!(network);
            assert!(convert(&value).is_none());
        }
        let mut value = primary();
        value["settings"]["vnext"][0]["users"][0]["encryption"] = json!("unsupported");
        assert!(convert(&value).is_none());
        assert!(links("{\"outbounds\":[]}").is_none());
        assert!(links("not json").is_none());
    }

    #[test]
    fn batch_export_preserves_names_and_ipv6() {
        let mut value = primary();
        value["settings"]["vnext"][0]["address"] = json!("2001:db8::1");
        let pairs = links(&json!([{"remarks":"One","outbounds":[value]}, {"remarks":"Two","outbounds":[primary()]}]).to_string()).unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[1].0, "Two");
        assert_eq!(super::super::vpn::outbound(&pairs[0].1).unwrap()["server"], "2001:db8::1");
    }

    #[test]
    fn remote_socks_detour_is_preserved_but_local_helper_is_rejected() {
        let mut main = primary();
        main["streamSettings"]["sockopt"] = json!({"dialerProxy":"helper"});
        let mut helper = json!({"protocol":"socks","tag":"helper","settings":{"servers":[{
            "address":"remote.example","port":1080,"users":[{"user":"test","pass":"synthetic"}]}]}});
        let exported = json!({"remarks":"NL","outbounds":[main.clone(),helper.clone()]});
        let pairs = links(&exported.to_string()).unwrap();
        assert_eq!(pairs.len(),1);
        let bundle = super::super::vpn::outbound(&pairs[0].1).unwrap();
        assert_eq!(bundle["_scdesk_outbounds"][0]["detour"], "scdesk-upstream");
        assert_eq!(bundle["_scdesk_outbounds"][1]["password"], "synthetic");
        helper["settings"]["servers"][0]["address"] = json!("127.0.0.1");
        assert!(chain(&main,&[main.clone(),helper]).is_none());
        assert!(chain(&main,&[main.clone()]).is_none());
        main["streamSettings"]["sockopt"]["interface"] = json!("tun0");
        assert!(chain(&main,&[main.clone()]).is_none());
    }
}
