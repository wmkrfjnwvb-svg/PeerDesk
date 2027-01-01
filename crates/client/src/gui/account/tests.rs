use super::*;
use crate::gui::{form::ConnectForm, i18n::ZH};
use std::collections::VecDeque;

#[derive(Default)]
struct Memory {
    saved: Option<String>,
    reads: std::cell::Cell<usize>,
}
impl Store for Memory {
    fn read(&self) -> Result<Option<String>, Failure> {
        self.reads.set(self.reads.get() + 1);
        Ok(self.saved.clone())
    }
    fn replace(&mut self, value: Option<&str>) -> Result<(), Failure> {
        self.saved = value.map(str::to_owned);
        Ok(())
    }
}

#[derive(Default)]
struct Mock {
    calls: Vec<(String, Option<String>, Option<Value>)>,
    methods: Vec<Method>,
    replies: VecDeque<Result<Value, Failure>>,
}
impl Transport for Mock {
    fn send(
        &mut self,
        method: Method,
        url: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, Failure> {
        self.methods.push(method);
        self.calls
            .push((url.to_owned(), bearer.map(str::to_owned), body));
        self.replies.pop_front().ok_or(Failure::Protocol)?
    }
}
fn tokens(index: u64) -> Value {
    json!({"access":format!("jwt{index}"),"refresh":format!("refresh{index}"),"expires_in":600,"session":"session"})
}
fn ticket() -> String {
    format!("r1.{}", "t".repeat(43))
}
fn me() -> Value {
    json!({"name":"139****1122","id":"42","session":"session","signal_pin":"ab".repeat(32),"relay_token":ticket(),"membership":{"vip":true,"unlimited":true,"expires_at":1800,"remaining_bytes":0,"monthly_bytes":0}})
}
fn worker(replies: impl IntoIterator<Item = Result<Value, Failure>>) -> Worker<Mock, Memory> {
    Worker::new(
        Mock {
            calls: vec![],
            methods: vec![],
            replies: replies.into_iter().collect(),
        },
        Memory::default(),
    )
}

#[test]
fn only_native_phone_and_six_digit_code_are_accepted() {
    assert!(valid_phone("13900001122"));
    assert!(!valid_phone("12900001122"));
    assert!(!valid_phone("1390000112x"));
    assert!(!valid_phone("1390000112"));
    assert!(valid_code("001200"));
    assert!(!valid_code("1200"));
    assert!(!valid_code("00120x"));
}

#[test]
fn restoring_rotating_and_signing_out_read_the_saved_refresh_only_once() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(tokens(2)),
        Ok(me()),
        Ok(json!({})),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    assert_eq!(a.store.reads.get(), 1);
    assert_eq!(a.store.saved.as_deref(), Some("refresh1"));
    a.sync(1541)?;
    assert_eq!(a.api.calls[2].2, Some(json!({"refresh":"refresh1"})));
    assert_eq!(a.store.saved.as_deref(), Some("refresh2"));
    a.apply(Command::Logout, 1542)?;
    assert!(a.store.saved.is_none());
    assert_eq!(a.store.reads.get(), 1);
    Ok(())
}

#[test]
fn sms_login_rotates_before_expiry_and_persists_only_the_latest_refresh() -> Result<(), Failure> {
    let mut a = worker([
        Ok(json!({"challenge":"challenge"})),
        Ok(tokens(1)),
        Ok(me()),
        Ok(tokens(2)),
        Ok(me()),
    ]);
    a.apply(Command::Sms("13900001122".into()), 1000)?;
    a.apply(Command::Login("001200".into()), 1001)?;
    assert!(a.state.ready(1001));
    assert_eq!(a.store.saved.as_deref(), Some("refresh1"));
    assert_eq!(a.api.calls[0].0, format!("{API}/auth/sms/send"));
    assert_eq!(
        a.api.calls[1].2,
        Some(json!({"challenge":"challenge","code":"001200","platform":std::env::consts::OS}))
    );
    assert_eq!(a.api.calls[2].1.as_deref(), Some("jwt1"));
    a.sync(1541)?;
    assert_eq!(a.api.calls[3].2, Some(json!({"refresh":"refresh1"})));
    assert_eq!(a.api.calls[4].1.as_deref(), Some("jwt2"));
    assert_eq!(a.store.saved.as_deref(), Some("refresh2"));
    Ok(())
}

#[test]
fn unauthorized_me_rotates_once_then_clears_revoked_login() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Err(Failure::Unauthorized),
        Ok(tokens(2)),
        Ok(me()),
        Err(Failure::Unauthorized),
        Err(Failure::Unauthorized),
    ]);
    a.store.saved = Some("previous".into());
    a.restore(1000)?;
    a.sync(1050)?;
    assert!(a.state.ready(1050));
    assert_eq!(a.store.saved.as_deref(), Some("refresh2"));
    assert_eq!(a.sync(1150), Err(Failure::Unauthorized));
    assert!(!a.state.ready(1150));
    assert!(a.store.saved.is_none());
    assert!(a.grant.is_none());
    Ok(())
}

#[test]
fn logout_revokes_current_bearer_and_drops_local_secrets_before_io_failure() -> Result<(), Failure>
{
    let mut a = worker([Ok(tokens(1)), Ok(me()), Err(Failure::Offline)]);
    a.store.saved = Some("restore".into());
    a.restore(1000)?;
    assert_eq!(a.apply(Command::Logout, 1020), Err(Failure::Offline));
    assert_eq!(a.api.calls[2].0, format!("{API}/auth/device/logout"));
    assert_eq!(a.api.calls[2].1.as_deref(), Some("jwt1"));
    assert!(a.store.saved.is_none());
    assert!(!a.state.ready(1020));
    Ok(())
}

#[test]
fn transient_error_keeps_rotated_credentials_but_never_replays_stale_ticket() -> Result<(), Failure>
{
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(tokens(2)),
        Err(Failure::Offline),
        Ok(me()),
    ]);
    a.store.saved = Some("first".into());
    a.restore(1000)?;
    assert_eq!(a.sync(1550), Err(Failure::Offline));
    assert_eq!(a.store.saved.as_deref(), Some("refresh2"));
    assert!(!a.state.ready(1601));
    a.sync(1610)?;
    assert!(a.state.ready(1610));
    assert_eq!(a.api.calls[4].1.as_deref(), Some("jwt2"));
    Ok(())
}

#[test]
fn tickets_are_bound_to_their_servers_and_cloud_credentials_never_reach_custom(
) -> Result<(), Box<dyn std::error::Error>> {
    let form = ConnectForm {
        addr: "123456789".into(),
        ..Default::default()
    };
    let mut official = form.target(&ZH, Ok(OFFICIAL_SERVER))?;
    let server = Server {
        addr: "127.0.0.1:4433".parse::<std::net::SocketAddr>()?.into(),
        pin: None,
    };
    let mut custom = form.target(&ZH, Ok(server))?;
    if let Target::Device { account, .. } = &mut custom {
        *account = "manual".into();
    }

    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(json!({"token":format!("s1.{}","f".repeat(64)),"expires_in":86400})),
    ]);
    assert!(!a.state.attach(&mut official, 1000));
    assert!(!a.state.attach(&mut custom, 1000));
    a.store.saved = Some("old".into());
    assert!(a.restore(1000).is_ok());
    assert!(a.state.attach(&mut official, 1000));
    assert!(!a.state.attach(&mut custom, 1000));
    assert!(matches!(&official, Target::Device{account,..} if *account==ticket()));
    a.api.replies.insert(0, Ok(json!({})));
    assert!(a.apply(Command::SelectServer(Some(server)), 1000).is_ok());
    assert!(a.store.saved.is_none() && a.state.profile.is_none());
    assert!(a.apply(Command::Sms("13900001122".into()), 1000).is_err());
    assert!(a
        .apply(
            Command::Custom {
                server,
                url: "https://console.test".into(),
                user: "alice".into(),
                password: "password".into()
            },
            1000
        )
        .is_ok());
    assert_eq!(a.api.calls[3].0, "https://console.test/api/login");
    assert!(a.api.calls[3].1.is_none());
    assert!(a.state.attach(&mut custom, 1001));
    assert!(matches!(custom, Target::Device{account,..} if account.starts_with("s1.")));
    assert!(!a.state.attach(&mut official, 1001));
    assert!(!a.state.attach(&mut official, 1601));
    Ok(())
}

#[test]
fn rejects_unsafe_and_official_console_addresses() {
    for url in [
        "http://server.test",
        "https://server.test/login",
        "https://api.peerdesk.cn",
        "https://signal.peerdesk.cn.",
        "https://peerdesk.cn",
        "https://user@server.test",
        "https://server.test/?token=x",
    ] {
        assert!(console_url(url).is_err(), "{url}");
    }
}

#[test]
fn account_book_and_passwords_use_current_scope_and_refresh_401_once() -> Result<(), Failure> {
    let password = "a-permanent-password";
    let fingerprint = "ca".repeat(32);
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(
            json!({"devices":[{"name":"Desk","code":"123456789","last_seen":990,"platform":"windows"}],"book":[],"book_version":"c".repeat(64)}),
        ),
        Err(Failure::Unauthorized),
        Ok(tokens(2)),
        Ok(json!({"password":password,"fingerprint":fingerprint})),
        Ok(json!({})),
        Ok(json!({})),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    let scope = a
        .state
        .scope(OFFICIAL_SERVER, 1000)
        .ok_or(Failure::Invalid)?;
    a.directory("Desktop", "123456781", 1000)?;
    assert_eq!(a.state.directory.peers.len(), 1);
    assert_eq!(
        a.api.calls[2].2,
        Some(json!({"name":"Desktop","code":"123456781"}))
    );
    assert_eq!(a.api.calls.len(), 3);
    let secret = a
        .read_password(&scope, "123456789", 1001)?
        .ok_or(Failure::Invalid)?;
    assert_eq!(secret.fingerprint, [0xca; 32]);
    assert_eq!(a.api.calls[5].1.as_deref(), Some("jwt2"));
    assert_eq!(
        a.api.calls[5].0,
        format!("{API}/device/passwords/123456789")
    );
    a.write_password(&scope, "123456789", Some((password, &fingerprint)), 1002)?;
    assert_eq!(
        a.api.calls[6].2,
        Some(json!({"password":password,"fingerprint":fingerprint}))
    );
    a.write_password(&scope, "123456789", None, 1003)?;
    assert_eq!(a.api.methods[7], Method::DELETE);
    assert!(a
        .write_password(&scope, "123456789", Some(("abcd2345", &fingerprint)), 1001)
        .is_err());
    assert!(a
        .write_password(&scope, "123456789", Some((password, "")), 1001)
        .is_err());
    assert!(a.read_password(&scope, "127.0.0.1", 1001).is_err());
    a.clear()?;
    assert!(a.read_password(&scope, "123456789", 1003).is_err());
    assert_eq!(a.api.calls.len(), 8);
    Ok(())
}

#[test]
fn self_hosted_password_uses_only_custom_origin_and_token() -> Result<(), Failure> {
    let server = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: Some([4; 32]),
    };
    let token = format!("s1.{}", "7".repeat(64));
    let mut a = worker([
        Ok(json!({"token":token,"expires_in":86400})),
        Err(Failure::Missing),
    ]);
    a.apply(Command::SelectServer(Some(server)), 100)?;
    a.apply(
        Command::Custom {
            server,
            url: "https://my.console.test:8743".into(),
            user: "alex".into(),
            password: "local".into(),
        },
        100,
    )?;
    let scope = a.state.scope(server, 101).ok_or(Failure::Invalid)?;
    assert!(a.read_password(&scope, "123456789", 102)?.is_none());
    assert_eq!(
        a.api.calls[1].0,
        "https://my.console.test:8743/api/passwords/123456789"
    );
    assert_eq!(a.api.calls[1].1.as_deref(), Some(token.as_str()));
    assert!(a.state.scope(OFFICIAL_SERVER, 104).is_none());
    let original = a.state.book_key(server, 104).ok_or(Failure::Protocol)?;
    let custom = a.state.custom.as_mut().ok_or(Failure::Protocol)?;
    custom.id += 1;
    assert_eq!(a.state.book_key(server, 104), Some(original.clone()));
    a.state.custom.as_mut().ok_or(Failure::Protocol)?.user = "another".into();
    assert_ne!(a.state.book_key(server, 104), Some(original));
    a.apply(Command::ClearCustom, 105)?;
    assert!(a.state.book_key(server, 105).is_none());
    assert!(a.read_password(&scope, "123456789", 106).is_err());
    assert_eq!(a.api.calls.len(), 3);
    assert!(a.api.calls[2].0.ends_with("/api/logout"));
    Ok(())
}

#[test]
fn cloud_password_is_pinned_and_invalidated_on_logout_or_switch(
) -> Result<(), Box<dyn std::error::Error>> {
    let now = unix_now();
    let mut worker = worker([Ok(tokens(1)), Ok(me())]);
    worker.store.saved = Some("first".into());
    assert!(worker.restore(now).is_ok());
    let scope = worker
        .state
        .scope(OFFICIAL_SERVER, now)
        .ok_or("no session")?;
    let binding = Binding {
        scope,
        fingerprint: [91; 32],
    };
    let tickets = Tickets::default();
    tickets.publish(&worker.state, true);
    let form = ConnectForm {
        addr: "123456789".into(),
        ..Default::default()
    };
    let mut target = form.target(&ZH, Ok(OFFICIAL_SERVER))?;
    assert!(tickets.prepare(&mut target, Some(&binding)));
    assert!(
        matches!(target,Target::Device{device:peerdesk_net::rendezvous::Lookup::Device(id),..} if id==[91;32])
    );
    let server = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: None,
    };
    let mut other = form.target(&ZH, Ok(server))?;
    assert!(!tickets.prepare(&mut other, Some(&binding)));
    tickets.publish(&State::default(), true);
    assert!(!tickets.prepare(&mut target, Some(&binding)));
    Ok(())
}

#[test]
fn bad_otp_never_triggers_a_refresh_or_hits_device_profile() {
    let mut worker = worker([
        Ok(json!({"challenge":"fixture"})),
        Err(Failure::Unauthorized),
    ]);
    assert!(worker.apply(Command::Sms("13900001122".into()), 1).is_ok());
    assert_eq!(
        worker.apply(Command::Login("000000".into()), 2),
        Err(Failure::Invalid)
    );
    assert!(worker.store.saved.is_none());
    assert!(!worker.state.signed_in);
    assert_eq!(worker.api.calls.len(), 2);
}

#[test]
fn mismatched_profile_session_and_invalid_tickets_do_not_authorize_connections() {
    for field in ["session", "relay_token"] {
        let mut profile = me();
        profile[field] = json!("wrong");
        let mut worker = worker([Ok(tokens(1)), Ok(profile)]);
        worker.store.saved = Some("first".into());
        assert_eq!(worker.restore(10), Err(Failure::Protocol));
        assert!(!worker.state.ready(11));
    }
}

#[test]
fn rejects_unbound_secrets_and_enforces_code_and_account() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(json!({"password":"valid-secret","fingerprint":"0".repeat(64)})),
    ]);
    a.store.saved = Some("restore".into());
    a.restore(1000)?;
    let scope = a
        .state
        .scope(OFFICIAL_SERVER, 1000)
        .ok_or(Failure::Invalid)?;
    assert!(a
        .write_password(
            &scope,
            "123456789",
            Some(("valid-secret", &"0".repeat(64))),
            1001
        )
        .is_err());
    assert!(a.read_password(&scope, "123456789", 1001).is_err());
    assert_eq!(a.api.calls.len(), 3);
    Ok(())
}

#[test]
fn due_checks_follow_the_jwt_and_tier_expiration_before_the_next_heartbeat() -> Result<(), Failure>
{
    let mut a = worker([Ok(tokens(1)), Ok(me())]);
    a.store.saved = Some("restore".into());
    a.restore(1000)?;
    assert_eq!(a.next_check(1000), 1060);
    assert_eq!(a.next_check(1520), 1540);
    a.state
        .profile
        .as_mut()
        .ok_or(Failure::Invalid)?
        .membership
        .expires_at = 1525;
    assert_eq!(a.next_check(1520), 1525);
    a.state.error = Some(Failure::Offline);
    assert_eq!(a.next_check(1540), 1570);
    Ok(())
}

#[test]
fn official_ticket_travels_only_with_the_expected_signal_pin() -> Result<(), Failure> {
    let mut profile = me();
    profile["signal_pin"] = json!("ab".repeat(32));
    let mut a = worker([Ok(tokens(1)), Ok(profile)]);
    a.store.saved = Some("restore".into());
    a.restore(1000)?;
    let form = ConnectForm {
        addr: "123456789".into(),
        ..Default::default()
    };
    let mut official = form
        .target(&ZH, Ok(OFFICIAL_SERVER))
        .map_err(|_| Failure::Protocol)?;
    assert!(a.state.attach(&mut official, 1001));
    assert!(
        matches!(&official,Target::Device{server,account,..} if server.pin==Some([0xab;32]) && *account==ticket())
    );
    let conflicting = Server {
        addr: OFFICIAL_SERVER.addr,
        pin: Some([0xcd; 32]),
    };
    let mut other = form
        .target(&ZH, Ok(conflicting))
        .map_err(|_| Failure::Protocol)?;
    assert!(!a.state.attach(&mut other, 1001));
    assert!(matches!(other,Target::Device{account,..} if account.is_empty()));
    let custom = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: Some([5; 32]),
    };
    let mut local = form
        .target(&ZH, Ok(custom))
        .map_err(|_| Failure::Protocol)?;
    let copy = local.clone();
    assert!(!a.state.attach(&mut local, 1001));
    assert_eq!(copy, local);
    Ok(())
}

#[test]
fn invalid_server_pins_are_never_treated_as_no_pin() {
    for pin in [
        "".into(),
        "ff".repeat(31),
        "AB".repeat(32),
        "z".repeat(64),
        "00".repeat(32),
    ] {
        let mut profile = me();
        profile["signal_pin"] = json!(pin);
        let mut a = worker([Ok(tokens(1)), Ok(profile)]);
        a.store.saved = Some("restore".into());
        assert_eq!(a.restore(1000), Err(Failure::Protocol));
        assert!(!a.state.ready(1001));
    }
}

#[test]
fn missing_signal_pin_keeps_profile_but_sends_no_credentials() -> Result<(), Failure> {
    let mut profile = me();
    profile
        .as_object_mut()
        .ok_or(Failure::Invalid)?
        .remove("signal_pin");
    let mut a = worker([Ok(tokens(1)), Ok(profile)]);
    a.store.saved = Some("restore".into());
    a.restore(1000)?;
    assert!(a.state.ready(1001));
    let form = ConnectForm {
        addr: "123456789".into(),
        ..Default::default()
    };
    let mut official = form
        .target(&ZH, Ok(OFFICIAL_SERVER))
        .map_err(|_| Failure::Protocol)?;
    assert!(!a.state.attach(&mut official, 1001));
    assert!(matches!(official,Target::Device{account,..} if account.is_empty()));
    Ok(())
}

#[test]
fn desktop_and_phone_one_time_codes_never_enter_password_sync() {
    for code in [
        "abcd2345",
        "ABCDEFGHJK",
        "23456789AB",
        "ZZZZZZZZZZ",
        "2345678923",
    ] {
        assert!(!persistent_password(code), "temporary access code rejected");
    }
    for password in ["permanent-code", "Regular#12", "ABCD0EFGHI"] {
        assert!(persistent_password(password));
    }
}

fn picture_fixture(id: &str, wrong: bool) -> Value {
    use base64::Engine;
    let mut bytes = Vec::new();
    {
        let mut image = png::Encoder::new(&mut bytes, 190, 64);
        image.set_color(png::ColorType::Rgb);
        let mut writer = image.write_header().unwrap();
        writer.write_image_data(&vec![220; 190 * 64 * 3]).unwrap();
    }
    json!({"captcha_required":true,"captcha_id":id,"captcha_png":base64::engine::general_purpose::STANDARD.encode(&bytes),"captcha_error":wrong,"expires_in":120})
}

#[test]
fn graphic_verification_issues_no_sms_until_server_confirms_and_tracks_each_replacement(
) -> Result<(), Failure> {
    let mut a = worker([
        Ok(picture_fixture("first", false)),
        Ok(picture_fixture("second", false)),
        Ok(picture_fixture("third", true)),
        Ok(json!({"challenge":"approved"})),
        Ok(tokens(1)),
        Ok(me()),
    ]);
    a.apply(Command::Sms("13900001122".into()), 1000)?;
    let SmsStep::Picture(first) = &a.state.sms else {
        panic!("expected image gate")
    };
    assert_eq!(first.image.size, [190, 64]);
    assert_eq!(first.expires_at, 1120);
    assert!(!first.wrong);
    assert!(a.challenge.is_none());
    assert_eq!(
        a.apply(Command::Login("123456".into()), 1001),
        Err(Failure::Invalid)
    );
    assert_eq!(
        a.apply(Command::VerifyCaptcha("ABCD".into()), 1001),
        Err(Failure::Invalid)
    );
    assert_eq!(a.api.calls.len(), 1);
    a.apply(Command::RefreshCaptcha, 1002)?;
    assert_eq!(
        a.api.calls[1].2,
        Some(json!({"phone":"13900001122","captcha_refresh":true}))
    );
    assert!(a.challenge.is_none());
    a.apply(Command::VerifyCaptcha("a2b3c".into()), 1003)?;
    assert_eq!(
        a.api.calls[2].2,
        Some(json!({"phone":"13900001122","captcha_id":"second","captcha_answer":"A2B3C"}))
    );
    assert!(
        matches!(a.state.sms,SmsStep::Picture(ref picture) if picture.wrong && picture.expires_at==1123)
    );
    a.apply(Command::VerifyCaptcha("Xyz45".into()), 1004)?;
    assert_eq!(
        a.api.calls[3].2,
        Some(json!({"phone":"13900001122","captcha_id":"third","captcha_answer":"XYZ45"}))
    );
    assert!(matches!(a.state.sms, SmsStep::Sent { at: 1004 }));
    assert_eq!(
        a.apply(Command::Sms("13900001122".into()), 1013),
        Err(Failure::Limited)
    );
    a.apply(Command::Login("001234".into()), 1064)?;
    assert!(a.state.ready(1064));
    assert!(matches!(a.state.sms, SmsStep::Idle));
    Ok(())
}

#[test]
fn changing_number_or_returning_forgets_captcha_and_sms_challenge() -> Result<(), Failure> {
    let mut a = worker([
        Ok(picture_fixture("old", false)),
        Ok(json!({"challenge":"sms"})),
    ]);
    a.apply(Command::Sms("13900001122".into()), 1000)?;
    a.apply(Command::ResetSms, 1001)?;
    assert!(matches!(a.state.sms, SmsStep::Idle));
    assert_eq!(
        a.apply(Command::VerifyCaptcha("A1BC2".into()), 1002),
        Err(Failure::Invalid)
    );
    assert_eq!(
        a.apply(Command::RefreshCaptcha, 1002),
        Err(Failure::Invalid)
    );
    a.apply(Command::Sms("13800001122".into()), 1003)?;
    assert_eq!(a.api.calls[1].2, Some(json!({"phone":"13800001122"})));
    a.apply(Command::ResetSms, 1004)?;
    assert_eq!(
        a.apply(Command::Login("012345".into()), 1005),
        Err(Failure::Invalid)
    );
    assert!(a.challenge.is_none());
    Ok(())
}

#[test]
fn expired_images_refresh_safely_and_bad_images_never_look_like_a_sent_sms() -> Result<(), Failure>
{
    let mut malformed = picture_fixture("broken", false);
    malformed["captcha_png"] = json!("not png");
    let mut a = worker([
        Ok(picture_fixture("old", false)),
        Ok(malformed),
        Err(Failure::Limited),
        Ok(picture_fixture("active", false)),
    ]);
    a.apply(Command::Sms("13900001122".into()), 1000)?;
    assert_eq!(
        a.apply(Command::VerifyCaptcha("A1BC2".into()), 1120),
        Err(Failure::Invalid)
    );
    assert_eq!(
        a.apply(Command::RefreshCaptcha, 1121),
        Err(Failure::Protocol)
    );
    assert!(matches!(a.state.sms, SmsStep::Picture(_)));
    assert_eq!(
        a.apply(Command::RefreshCaptcha, 1122),
        Err(Failure::Limited)
    );
    assert!(a.challenge.is_none());
    a.apply(Command::RefreshCaptcha, 1123)?;
    assert!(
        matches!(a.state.sms,SmsStep::Picture(ref picture) if !picture.wrong && picture.expires_at==1243)
    );
    Ok(())
}

#[test]
fn rate_limited_guess_can_only_recover_with_a_new_picture() -> Result<(), Failure> {
    let mut a = worker([
        Ok(picture_fixture("old", false)),
        Err(Failure::Limited),
        Ok(picture_fixture("active", false)),
    ]);
    a.apply(Command::Sms("13900001122".into()), 1000)?;
    assert_eq!(
        a.apply(Command::VerifyCaptcha("A1BC2".into()), 1001),
        Err(Failure::Limited)
    );
    assert_eq!(
        a.apply(Command::VerifyCaptcha("B1BC2".into()), 1002),
        Err(Failure::Invalid)
    );
    assert_eq!(a.api.calls.len(), 2);
    a.apply(Command::RefreshCaptcha, 1061)?;
    assert!(matches!(a.state.sms, SmsStep::Picture(ref pic) if pic.expires_at == 1181));
    Ok(())
}

#[test]
fn same_account_uses_a_short_lived_pin_bound_ticket_and_never_the_vault() -> Result<(), Failure> {
    let grant = format!("p0.{}", "a".repeat(64));
    let next = format!("p1.{}", "b".repeat(64));
    let pin = "ab".repeat(32);
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(
            json!({"devices":[],"book":[],"book_version":"d".repeat(64),"host":{"tickets":[grant,next],"remaining":59}}),
        ),
        Ok(json!({"devices":[],"book_version":"d".repeat(64)})),
        Ok(json!({"ticket":grant,"fingerprint":pin})),
        Err(Failure::Missing),
        Ok(json!({"ticket":"password","fingerprint":pin})),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    a.host_pin = Some("12".repeat(32));
    a.directory("Desktop", "123456781", 1000)?;
    assert!(a.state.directory.hosting.is_some());
    assert!(!a.poll_peers(1001)?);
    assert!(a.state.directory.hosting.is_some());
    let scope = a
        .state
        .scope(OFFICIAL_SERVER, 1000)
        .ok_or(Failure::Invalid)?;
    let secret = a
        .peer_access(&scope, "123456789", 1001)?
        .ok_or(Failure::Invalid)?;
    assert_eq!(secret.fingerprint, [0xab; 32]);
    assert_eq!(secret.password, grant);
    assert!(!persistent_password(&secret.password));
    assert!(a.peer_access(&scope, "123456789", 1002)?.is_none());
    assert!(a.peer_access(&scope, "123456789", 1002).is_err());
    assert!(a
        .peer_access(&Scope::Official("revoked".into()), "123456789", 1002)
        .is_err());
    assert!(a
        .api
        .calls
        .iter()
        .all(|(path, _, _)| !path.contains("passwords")));
    assert_eq!(a.api.calls[4].0, format!("{API}/device/peers/access"));
    assert_eq!(a.api.calls[4].2, Some(json!({"code":"123456789"})));
    Ok(())
}

#[test]
fn full_book_accepts_updates_and_replaces_every_entry_on_change() -> Result<(), Failure> {
    let contacts: Vec<_> = (0..5000)
        .map(|i| {
            json!({
                "code": format!("{i:09}"), "name": "😀".repeat(40), "favorite": false
            })
        })
        .collect();
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(json!({"devices":[],"book":contacts,"book_version":"a".repeat(64)})),
        Ok(
            json!({"devices":[],"book":[{"code":"999999999","name":"New","favorite":true}],"book_version":"b".repeat(64)}),
        ),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    a.poll_peers(1000)?;
    assert_eq!(a.state.directory.contacts.len(), 5000);
    assert!(a.state.directory.full_for("999999999"));
    let scope = a
        .state
        .scope(OFFICIAL_SERVER, 1000)
        .ok_or(Failure::Invalid)?;
    assert_eq!(
        a.run_job(
            Job::Contact {
                scope,
                code: "999999999".into(),
                save: Some(("New".into(), true, vec![])),
            },
            1000
        ),
        Err(Failure::BookFull)
    );
    assert!(!a.state.directory.full_for("000000001"));
    a.poll_peers(1002)?;
    assert_eq!(a.state.directory.contacts.len(), 1);
    assert_eq!(a.state.directory.contacts[0].name, "New");
    Ok(())
}

#[test]
fn custom_poll_is_read_only_and_signout_removes_both_lists() -> Result<(), Failure> {
    let server = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: None,
    };
    let token = format!("s1.{}", "a".repeat(64));
    let peers = json!([{"name":"desk","code":"123456789","platform":"macOS","last_seen":102}]);
    let v1 = "a".repeat(64);
    let v2 = "b".repeat(64);
    let mut a = worker([
        Ok(json!({"token":token,"expires_in":86400})),
        Ok(
            json!({"devices":peers,"book_version":v1,"book":[{"name":"office","code":"123456789","favorite":true}]}),
        ),
        Ok(
            json!({"devices":peers,"book_version":v2,"book":[{"name":"Home","code":"123456789","favorite":false}]}),
        ),
        Ok(json!({"devices":peers,"book_version":v2})),
        Ok(json!({"devices":[],"book_version":v1})),
        Ok(json!({"devices":peers,"book":[],"book_version":"e".repeat(64)})),
        Err(Failure::Offline),
        Ok(json!({"ok":true})),
    ]);
    a.selected = Some(server);
    a.store.saved = Some("old".into());
    a.restore(100)?;
    assert!(a.api.calls.is_empty() && a.store.saved.is_none());
    assert_eq!(a.store.reads.get(), 0);
    a.apply(
        Command::Custom {
            server,
            url: "https://local.example".into(),
            user: "office".into(),
            password: "test".into(),
        },
        100,
    )?;
    a.code = Some(String::new());
    a.poll_directory(100)?;
    assert_eq!(cloud::PEER_INTERVAL, Duration::from_secs(2));
    assert!(a.poll_peers(102)?);
    assert_eq!(a.api.methods, [Method::POST, Method::PUT, Method::GET]);
    assert!(a.api.calls[2]
        .0
        .ends_with(&format!("/device/peers?book_version={v1}")));
    assert_eq!(a.state.directory.contacts[0].name, "Home");
    assert!(!a.state.directory.contacts[0].favorite);
    assert!(!a.poll_peers(104)?);
    assert!(a.poll_peers(106).is_err());
    assert_eq!(a.state.directory.contacts.len(), 1);
    assert_eq!(a.state.directory.peers.len(), 1);
    assert!(a.poll_peers(108)?);
    assert!(a.state.directory.contacts.is_empty());
    assert!(a.poll_peers(110).is_err());
    assert_eq!(a.state.directory.peers.len(), 1);
    a.apply(Command::ClearCustom, 111)?;
    assert!(a.state.directory.contacts.is_empty() && a.state.directory.peers.is_empty());
    assert!(a
        .api
        .calls
        .iter()
        .all(|v| v.0.starts_with("https://local.example/api/")));
    assert!(a
        .api
        .calls
        .iter()
        .skip(1)
        .all(|v| v.1.as_deref() == Some(&token)));
    Ok(())
}

#[test]
fn mac_startup_never_touches_credentials_until_continue() -> Result<(), Failure> {
    let mut a = worker([Ok(tokens(1)), Ok(me())]);
    a.store.saved = Some("existing".into());
    a.startup(Some(true), 1000)?;
    assert!(a.state.resume && !a.state.signed_in);
    assert_eq!(a.store.reads.get(), 0);
    assert!(a.api.calls.is_empty());
    a.apply(Command::Continue, 1001)?;
    assert!(a.state.ready(1001) && !a.state.resume);
    assert_eq!(a.apply(Command::Continue, 1002), Err(Failure::Invalid));
    assert_eq!(a.store.reads.get(), 1);

    let mut b = worker([]);
    b.startup(Some(true), 1000)?;
    b.apply(Command::Continue, 1001)?;
    assert!(!b.state.resume && !b.state.signed_in);
    assert_eq!(b.store.reads.get(), 1);
    assert!(b.api.calls.is_empty());
    b.selected = Some(Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: None,
    });
    b.store.saved = Some("untouched".into());
    b.startup(Some(true), 1002)?;
    assert!(!b.state.resume && b.store.saved.is_some());
    assert_eq!(b.apply(Command::Continue, 1003), Err(Failure::Invalid));
    assert_eq!(b.store.reads.get(), 1);
    Ok(())
}

#[test]
fn host_settings_require_the_live_scope_and_explicit_confirmation() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(json!({"record":null})),
        Ok(json!({"ok":true})),
        Ok(json!({"record":"security\nlong-synthetic"})),
        Ok(json!({})),
        Err(Failure::Missing),
        Err(Failure::Offline),
    ]);
    a.store.saved = Some("old".into());
    a.restore(1000)?;
    let scope = a
        .state
        .scope(OFFICIAL_SERVER, 1000)
        .ok_or(Failure::Invalid)?;
    let id = peerdesk_net::Identity::generate().map_err(|_| Failure::Invalid)?;
    assert_eq!(a.host_access(&scope, &id, None, 1000)?, None);
    let record = "security\nlong-synthetic";
    assert_eq!(
        a.host_access(&scope, &id, Some(record.into()), 1000)?
            .as_deref(),
        Some(record)
    );
    assert_eq!(
        a.host_access(&scope, &id, None, 1000)?.as_deref(),
        Some(record)
    );
    assert_eq!(
        a.host_access(&scope, &id, None, 1000),
        Err(Failure::Protocol)
    );
    assert_eq!(
        a.host_access(&scope, &id, None, 1000),
        Err(Failure::Missing)
    );
    assert_eq!(
        a.host_access(&scope, &id, Some("temporary".into()), 1000),
        Err(Failure::Offline)
    );
    assert_eq!(a.api.calls[2].0, format!("{API}/device/host-access"));
    assert_eq!(a.api.calls[2].2, a.api.calls[4].2);
    assert!(!a.api.calls[2].0.contains(record));
    assert!(!a.api.calls[2]
        .2
        .as_ref()
        .unwrap()
        .to_string()
        .contains(&peerdesk_net::identity::to_hex(&id.fingerprint())));
    a.clear()?;
    assert_eq!(
        a.host_access(&scope, &id, None, 1001),
        Err(Failure::Invalid)
    );
    assert_eq!(a.api.calls.len(), 8);
    Ok(())
}

#[test]
fn seeded_host_settings_follow_the_last_confirmed_mode_across_restarts() -> Result<(), Failure> {
    use crate::gui::access::{Access, Editor, Mode};
    use peerdesk_core::auth::Auth;
    for seed in [
        0,
        1,
        2,
        42,
        443,
        3478,
        0xdead_beef,
        0x5eed_cafe,
        0x0123_4567_89ab_cdef,
        u64::MAX,
    ] {
        let mut rng = seed;
        let id = peerdesk_net::Identity::generate().map_err(|_| Failure::Invalid)?;
        let mut a = worker([Ok(tokens(1)), Ok(me())]);
        a.store.saved = Some("existing".into());
        a.startup(Some(true), 1000)?;
        assert_eq!(a.store.reads.get(), 0);
        a.apply(Command::Continue, 1000)?;
        let mut db: Option<String> = None;
        let mut current = Access::from_server(None).map_err(|_| Failure::Protocol)?;
        let mut expected = Mode::Temporary;
        for step in 0..96 {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let event = (rng >> 32) % 12;
            let scope = a
                .state
                .scope(OFFICIAL_SERVER, 1000)
                .ok_or(Failure::Invalid)?;
            let before = current.auth();
            let temporary = current.temporary().map(str::to_string);
            match event {
                0..=4 => {
                    let mode = match event {
                        0 => Mode::Temporary,
                        1 | 2 => Mode::Both,
                        _ => Mode::Security,
                    };
                    let mut editor = Editor::new(mode);
                    if mode != Mode::Temporary {
                        editor.secret = if step % 2 == 0 {
                            "界".repeat(128)
                        } else {
                            "密".repeat(10)
                        };
                        editor.confirm = editor.secret.clone();
                    }
                    let record = current.record(&editor, &ZH).map_err(|_| Failure::Invalid)?;
                    if let Some(tmp) = temporary {
                        assert!(!record.contains(&tmp), "seed={seed} step={step}");
                    }
                    let success = event != 2 && event != 4;
                    a.api.replies.push_back(if success {
                        Ok(json!({"ok":true}))
                    } else if event == 2 {
                        Err(Failure::Offline)
                    } else {
                        Ok(json!({"ok":false}))
                    });
                    let result = a.host_access(&scope, &id, Some(record.clone()), 1000);
                    if success {
                        db = Some(record);
                        expected = mode;
                        current = Access::from_server(result?.as_deref())
                            .map_err(|_| Failure::Protocol)?;
                    } else {
                        assert!(result.is_err(), "seed={seed} step={step}");
                        assert_eq!(before, current.auth());
                    }
                }
                5 | 6 => {
                    let mut restarted = worker([Ok(tokens(1)), Ok(me()), Ok(json!({"record":db}))]);
                    restarted.store.saved = a.store.saved.take();
                    restarted.startup(Some(true), 1000)?;
                    assert_eq!(restarted.store.reads.get(), 0);
                    restarted.apply(Command::Continue, 1000)?;
                    let active = restarted
                        .state
                        .scope(OFFICIAL_SERVER, 1000)
                        .ok_or(Failure::Invalid)?;
                    let result = restarted.host_access(&active, &id, None, 1000)?;
                    current =
                        Access::from_server(result.as_deref()).map_err(|_| Failure::Protocol)?;
                    if let Some(tmp) = temporary {
                        assert_ne!(current.temporary(), Some(tmp.as_str()));
                    }
                    a = restarted;
                }
                7 => current.renew().map_err(|_| Failure::Protocol)?,
                8 | 9 => {
                    a.api.replies.push_back(if event == 8 {
                        Err(Failure::Missing)
                    } else {
                        Ok(json!({"record":false}))
                    });
                    assert!(
                        a.host_access(&scope, &id, None, 1000).is_err(),
                        "seed={seed} step={step}"
                    );
                }
                10 => {
                    for invalid in [
                        "x".repeat(9),
                        "密".repeat(129),
                        " ".repeat(12),
                        "bad\npassword".into(),
                        format!("p0.{}", "a".repeat(64)),
                    ] {
                        let mut editor = Editor::new(Mode::Security);
                        editor.secret = invalid.clone();
                        editor.confirm = invalid;
                        assert!(
                            current.record(&editor, &ZH).is_err(),
                            "seed={seed} step={step}"
                        );
                    }
                }
                _ => {
                    a.api.replies.push_back(Ok(json!({"record":"corrupt"})));
                    let invalid = a.host_access(&scope, &id, None, 1000)?;
                    assert!(Access::from_server(invalid.as_deref()).is_err());
                }
            }
            assert_eq!(current.mode, expected, "seed={seed} step={step}");
            assert_eq!(
                current.temporary().is_some(),
                expected != Mode::Security,
                "seed={seed} step={step}"
            );
            assert_eq!(
                matches!(current.auth(), Auth::Either { .. }),
                expected == Mode::Both
            );
            assert!(a.api.replies.is_empty());
        }
    }
    Ok(())
}

#[test]
fn self_hosted_access_round_trip_never_uses_official_tokens_or_identifiers() -> Result<(), Failure>
{
    let server = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: None,
    };
    let id = peerdesk_net::Identity::generate().map_err(|_| Failure::Invalid)?;
    let token = format!("s1.{}", "b".repeat(64));
    let record = "both\nlong-synthetic";
    let mut a = worker([
        Ok(json!({"token":token,"expires_in":600})),
        Ok(json!({"ok":true})),
        Ok(json!({"record":record})),
        Err(Failure::Unauthorized),
    ]);
    a.selected = Some(server);
    a.startup(Some(true), 1000)?;
    a.apply(
        Command::Custom {
            server,
            user: "account".into(),
            url: "https://local.example".into(),
            password: "local".into(),
        },
        1000,
    )?;
    let scope = a.state.scope(server, 1001).ok_or(Failure::Invalid)?;
    for value in [Some(record.into()), None] {
        let (tx, rx) = mpsc::channel();
        a.run_job(
            Job::HostAccess {
                scope: scope.clone(),
                identity: id.clone(),
                record: value,
                reply: tx,
            },
            1001,
        )?;
        assert_eq!(
            rx.recv().map_err(|_| Failure::Protocol)??.as_deref(),
            Some(record)
        );
        let (url, bearer, body) = a.api.calls.last().ok_or(Failure::Protocol)?;
        assert_eq!(url, "https://local.example/api/device/host-access");
        assert_eq!(bearer.as_deref(), Some(token.as_str()));
        let host = body
            .as_ref()
            .and_then(|b| b["host"].as_str())
            .ok_or(Failure::Protocol)?;
        assert_eq!(host, id.host_access_slot("https://local.example/api"));
        assert_ne!(host, id.host_access_slot(API));
    }
    assert_eq!(
        a.host_access(&scope, &id, None, 1002),
        Err(Failure::Unauthorized)
    );
    assert!(a.state.scope(server, 1003).is_none());
    assert_eq!(a.store.reads.get(), 0);
    Ok(())
}

#[test]
fn can_resend_in_ten_seconds_without_replacing_a_challenge_early() -> Result<(), Failure> {
    let mut a = worker([
        Ok(json!({"challenge":"first"})),
        Ok(json!({"challenge":"second"})),
    ]);
    let send = || Command::Sms("13900001122".into());
    a.apply(send(), 1000)?;
    assert_eq!(a.apply(send(), 1009), Err(Failure::Limited));
    a.apply(send(), 1010)?;
    assert_eq!(a.api.calls.len(), 2);
    Ok(())
}

#[test]
fn synced_devices_join_one_book_without_creating_connection_history() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(0)),
        Ok(me()),
        Ok(json!({
            "devices":[
                {"code":"","name":"Mac","platform":"macOS","last_seen":1},
                {"code":"000000001","name":"Mac","platform":"macOS","last_seen":2},
                {"code":"000000001","name":"Mac","platform":"macOS","last_seen":3},
                {"code":"000000002","name":"Mac","platform":"macOS","last_seen":3}
            ],"book_version":"a".repeat(64),
            "book":[{"code":"000000001","name":"Office","favorite":true,"group":["Work","Desktop"]}]
        })),
        Ok(json!({"devices":[],"book_version":"b".repeat(64),"book":[]})),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    a.poll_peers(1000)?;
    let mut book = super::super::book::Book::empty();
    let dir = &a.state.directory;
    assert_eq!(dir.peers.len(), 2);
    book.apply_directory(dir, "");
    book.apply_directory(dir, "");
    assert_eq!(book.devices().len(), 2);
    assert_eq!(book.favorites().len(), 1);
    let d = book.device_at("000000001").ok_or(Failure::Invalid)?;
    assert_eq!(d.title(), "Office");
    assert_eq!(book.group_path(d.group), ["Work", "Desktop"]);
    assert!(book.recent(10).is_empty());
    a.poll_peers(1002)?;
    book.apply_directory(&a.state.directory, "");
    assert!(book.devices().is_empty());
    Ok(())
}

/// 实机问题：设备列表里出现的是自己，不是对方。本机没在被控时服务器不知道哪台是自己，
/// 同一台电脑旧的登录会话会被当成别的设备，客户端要自己滤掉。
#[test]
fn this_computer_is_never_listed_as_a_peer() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(json!({
            "devices":[
                {"code":"000000001","name":"This Mac","platform":"macOS","last_seen":3},
                {"code":"000000002","name":"Other Mac","platform":"macOS","last_seen":3}
            ],"book_version":"a".repeat(64),
            "book":[{"code":"000000001","name":"This Mac","favorite":true,"group":[]}]
        })),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    a.poll_peers(1000)?;
    let listed = |b: &super::super::book::Book| -> Vec<String> {
        b.devices().iter().map(|d| d.addr.clone()).collect()
    };
    let mut book = super::super::book::Book::empty();
    book.apply_directory(&a.state.directory, "000000001");
    assert_eq!(listed(&book), ["000000002"]);
    // 先列了出来、随后才登记到设备码：重新过滤时拿掉
    let mut book = super::super::book::Book::empty();
    book.apply_directory(&a.state.directory, "");
    assert_eq!(listed(&book).len(), 2);
    book.apply_directory(&a.state.directory, "000000001");
    assert_eq!(listed(&book), ["000000002"]);
    Ok(())
}

#[test]
fn editing_a_group_sends_no_local_connection_details() -> Result<(), Failure> {
    let mut a = worker([
        Ok(tokens(1)),
        Ok(me()),
        Ok(json!({"ok":true})),
        Ok(json!({"devices":[],"book_version":"a".repeat(64),"book":[]})),
    ]);
    a.store.saved = Some("saved".into());
    a.restore(1000)?;
    let scope = a
        .state
        .scope(OFFICIAL_SERVER, 1000)
        .ok_or(Failure::Invalid)?;
    a.run_job(
        Job::Contact {
            scope,
            code: "000000111".into(),
            save: Some(("Office".into(), true, vec!["Work".into()])),
        },
        1000,
    )?;
    assert_eq!(
        a.api.calls[2].2,
        Some(json!({"name":"Office","favorite":true,"group":["Work"]}))
    );
    assert_eq!(a.api.calls[3].0, format!("{API}/device/peers"));
    Ok(())
}

#[test]
fn offline_custom_logout_then_official_sms_uses_only_the_official_origin() -> Result<(), Failure> {
    let server = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: Some([3; 32]),
    };
    let token = format!("s1.{}", "1".repeat(64));
    let mut a = worker([
        Ok(json!({"token":token,"expires_in":600})),
        Err(Failure::Offline), // the old console is down during sign-out
        Err(Failure::Offline), // the first official request fails independently
        Ok(picture_fixture("id", false)),
        Ok(json!({"challenge":"ok"})),
        Ok(tokens(1)),
        Ok(me()),
    ]);
    a.selected = Some(server);
    a.startup(Some(true), 1000)?;
    let send = || Command::Sms("13900001122".into());
    assert_eq!(a.apply(send(), 1001), Err(Failure::Invalid));
    assert!(a.api.calls.is_empty());
    a.apply(
        Command::Custom {
            server,
            url: "https://private.test".into(),
            user: "test".into(),
            password: "synthetic".into(),
        },
        1002,
    )?;
    assert!(a.state.scope(server, 1002).is_some());
    a.code = Some("123456789".into());
    a.host_pin = Some("25".repeat(32));
    a.apply(Command::SelectServer(Some(OFFICIAL_SERVER)), 1003)?;
    assert_eq!(a.api.calls[1].0, "https://private.test/api/logout");
    assert_eq!(a.api.calls[1].1.as_deref(), Some(token.as_str()));
    assert!(a.state.scope(server, 1003).is_none());
    assert!(a.code.as_deref().is_none_or(str::is_empty) && a.host_pin.is_none());
    assert_eq!(a.apply(send(), 1004), Err(Failure::Offline));
    assert!(matches!(a.state.sms, SmsStep::Idle));
    a.apply(send(), 1006)?;
    assert!(matches!(a.state.sms, SmsStep::Picture(_)));
    a.apply(Command::VerifyCaptcha("ABC23".into()), 1008)?;
    for (url, bearer, _) in &a.api.calls[2..] {
        assert_eq!(url, "https://api.peerdesk.cn/api/v1/auth/sms/send");
        assert!(bearer.is_none());
    }
    assert_eq!(a.api.calls[2], a.api.calls[3]);
    a.apply(Command::Login("001234".into()), 1010)?;
    assert!(a.state.ready(1010));
    assert!(a.state.scope(server, 1010).is_none());
    assert_eq!(a.store.reads.get(), 0);
    Ok(())
}

#[test]
fn only_the_selected_sign_in_form_can_initiate_a_login() -> Result<(), Failure> {
    let custom = Server {
        addr: std::net::SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: None,
    };
    let credentials = || Command::Custom {
        server: custom,
        url: "https://office.test".into(),
        user: "test".into(),
        password: "synthetic".into(),
    };
    let sms = || Command::Sms("13900001122".into());
    let mut a = worker([
        Ok(picture_fixture("before-switch", false)),
        Err(Failure::Offline),
        Ok(json!({"token":format!("s1.{}", "a".repeat(64)),"expires_in":240})),
        Ok(json!({})),
        Ok(json!({"challenge":"after-switch"})),
    ]);
    a.startup(Some(false), 100)?;
    a.apply(sms(), 100)?;
    assert!(matches!(a.state.sms, SmsStep::Picture(_)));
    a.apply(Command::SelectServer(None), 101)?;
    assert!(matches!(a.state.sms, SmsStep::Idle));
    for command in [
        Command::VerifyCaptcha("12345".into()),
        Command::RefreshCaptcha,
        sms(),
        Command::Continue,
    ] {
        assert_eq!(a.apply(command, 102), Err(Failure::Invalid));
    }
    assert_eq!(a.api.calls.len(), 1);
    assert_eq!(a.apply(credentials(), 103), Err(Failure::Custom));
    assert_eq!(a.selected, Some(custom));
    assert_eq!(a.apply(sms(), 104), Err(Failure::Invalid));
    a.apply(credentials(), 105)?;
    assert_eq!(a.api.calls[1], a.api.calls[2]);
    assert_eq!(a.api.calls[1].0, "https://office.test/api/login");
    assert_eq!(
        a.api.calls[1].2,
        Some(json!({"username":"test","password":"synthetic"}))
    );
    a.apply(Command::SelectServer(Some(OFFICIAL_SERVER)), 106)?;
    assert!(a.apply(credentials(), 107).is_err());
    assert_eq!(a.selected, Some(OFFICIAL_SERVER));
    a.apply(sms(), 108)?;
    assert!(matches!(a.state.sms, SmsStep::Sent { .. }));
    assert_eq!(a.api.calls.len(), 5);
    Ok(())
}
