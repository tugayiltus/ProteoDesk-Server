"""The guards of hbbs. The unit tests, tests/admission.rs, tests/outbound.rs and tests/relay_regions.rs must catch all of them."""

ADMISSION, REGIONS, SERVICE = "admission.rs", "relay_regions.rs", "rendezvous_server.rs"

# name: (file, text in the source, replacement)
MUTANTS = {
    "punch hole: not asked": (SERVICE, 'match self.admit("punch_hole", &ph.id, &ph.token, Some(kind), addr, ws).await {', "match Ok::<_, String>(Grant::default()) {"),
    "relay: not asked": (SERVICE, 'match self.admit("relay", &rf.id, &rf.token, None, addr, ws).await {', "match Ok::<_, String>(Grant::default()) {"),
    "relay: refused but sent": (
        SERVICE,
        "allow_err!(self.send_to_tcp_sync(msg_out, addr).await);\n                            return true;",
        "allow_err!(self.send_to_tcp_sync(msg_out, addr).await);\n                            Grant::default()",
    ),
    "relay: silent refusal": (SERVICE, "refuse_reason: message,", ""),
    "punch hole: silent refusal": (SERVICE, "other_failure: message,", ""),
    "local address: no permissions": (
        SERVICE,
        "msg_out.set_fetch_local_addr(FetchLocalAddr {",
        "let grant = Grant::default();\n                msg_out.set_fetch_local_addr(FetchLocalAddr {",
    ),
    "punch hole: no permissions": (
        SERVICE,
        "msg_out.set_punch_hole(PunchHole {",
        "let grant = Grant::default();\n                msg_out.set_punch_hole(PunchHole {",
    ),
    "relay: no permissions": (SERVICE, "relay_request_for_peer(rf, addr, grant)", "relay_request_for_peer(rf, addr, Grant::default())"),
    "relay: permissions of the caller": (
        SERVICE,
        "control_permissions: grant.control_permissions,\n        controlled_context: grant.controlled_context,\n        ..request",
        "..request",
    ),
    "relay: token reaches the target": (SERVICE, "token: Default::default(),", ""),
    "transport: always tcp": (SERVICE, 'transport: if ws { "websocket" } else { "tcp" }', 'transport: "tcp"'),
    "key exchange: not offered": (SERVICE, "= (&self.admission, &self.inner.sk)", "= (None::<()>, &self.inner.sk)"),
    "key exchange: always offered": (SERVICE, "if let (Some(_), Some(sk)) = (&self.admission, &self.inner.sk)", "if let Some(sk) = &self.inner.sk"),
    "key exchange: reply in plain text": (SERVICE, "*encrypt = Some(Encrypt::new(key.clone()));", "let _ = encrypt;"),
    "key exchange: plain text accepted later": (SERVICE, "decrypt.dec(&mut bytes)?;", "decrypt.dec(&mut bytes).ok();"),
    "key exchange: bad answer accepted": (SERVICE, "let key = accept_key_exchange(&keys, &our_sk)?;", "let Ok(key) = accept_key_exchange(&keys, &our_sk) else { continue };"),
    "start: without private key": (SERVICE, "if admission.is_some() && sk.is_none() {", "if false {"),
    "start: half a setting": (ADMISSION, "if url.is_empty() || secret.is_empty() {", "if false {"),
    "start: half a setting is off": (ADMISSION, "if url.is_empty() && secret.is_empty() {", "if url.is_empty() || secret.is_empty() {"),
    "start: any scheme": (ADMISSION, 'if !matches!(parsed.scheme(), "http" | "https") {', "if false {"),
    "service: no secret": (ADMISSION, ".bearer_auth(&self.secret)", ""),
    "service: any status": (ADMISSION, "if response.status() != reqwest::StatusCode::OK {", "if false {"),
    "service: redirect is an answer": (ADMISSION, "if response.status() != reqwest::StatusCode::OK {", "if response.error_for_status_ref().is_err() {"),
    "service: waits longer": (ADMISSION, "Duration::from_millis(2_500)", "Duration::from_millis(6_000)"),
    "service: no answer allows": (ADMISSION, "Err(NOT_DECIDED.to_owned())", "Ok(Grant::default())"),
    "service: connection type lost": (ADMISSION, 'Ok(ConnType::FILE_TRANSFER) => "file_transfer"', 'Ok(ConnType::FILE_TRANSFER) => "desktop"'),
    "regions: caller first": (REGIONS, "for ip in [target, caller] {", "for ip in [caller, target] {"),
    "regions: caller not used": (REGIONS, "for ip in [target, caller] {", "for ip in [target] {"),
    "regions: unreachable relay given": (REGIONS, "if !found.is_empty() {", "if !own.is_empty() {"),
    "regions: widest network wins": (REGIONS, ".max_by_key(", ".min_by_key("),
    "regions: mapped address not known": (REGIONS, "let ip = ip.to_canonical();", ""),
    "regions: network listed twice": (REGIONS, "if !seen.insert((network.network(), network.prefix())) {", "if !seen.insert((network.network(), network.prefix())) && false {"),
    "regions: unknown relay accepted": (REGIONS, "if let Some(relay) = relays.iter().find(|it| !relay_servers.contains(it)) {", "if let Some(relay) = relays.iter().find(|_| false) {"),
    "regions: empty region accepted": (REGIONS, "if own.is_empty() || relays.is_empty() {", "if false {"),
    "regions: wrong file does not stop the start": (SERVICE, "RelayRegions::load(&regions_file, &relays)?", "RelayRegions::load(&regions_file, &relays).unwrap_or_default()"),
    "regions: reload has no effect": (SERVICE, "self.tx.send(Data::RelayRegions(regions)).ok();", ""),
    "outbound: asks for a new version": (
        "main.rs",
        "    RendezvousServer::start_with_bind(",
        """    std::thread::spawn(|| {
        let runtime = hbb_common::tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(reqwest::get("https://api.example.com/version/latest")).ok();
    });
    RendezvousServer::start_with_bind(""",
    ),
}
