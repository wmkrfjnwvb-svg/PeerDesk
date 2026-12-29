use super::*;
use crate::gui::{form::ConnectForm, i18n::ZH};
use std::collections::VecDeque;

#[derive(Default)]
struct Memory(Option<String>);
impl Store for Memory {
    fn read(&self) -> Result<Option<String>, Failure> {
        Ok(self.0.clone())
    }
    fn replace(&mut self, value: Option<&str>) -> Result<(), Failure> {
        self.0 = value.map(str::to_owned);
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
        Memory(None),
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
    assert_eq!(a.store.0.as_deref(), Some("refresh1"));
    assert_eq!(a.api.calls[0].0, format!("{API}/auth/sms/send"));
    assert_eq!(
        a.api.calls[1].2,
        Some(json!({"challenge":"challenge","code":"001200","platform":std::env::consts::OS}))
    );
    assert_eq!(a.api.calls[2].1.as_deref(), Some("jwt1"));
    a.sync(1541)?;
    assert_eq!(a.api.calls[3].2, Some(json!({"refresh":"refresh1"})));
    assert_eq!(a.api.calls[4].1.as_deref(), Some("jwt2"));
    assert_eq!(a.store.0.as_deref(), Some("refresh2"));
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
    a.store.0 = Some("previous".into());
    a.restore(1000)?;
    a.sync(1050)?;
    assert!(a.state.ready(1050));
    assert_eq!(a.store.0.as_deref(), Some("refresh2"));
    assert_eq!(a.sync(1150), Err(Failure::Unauthorized));
    assert!(!a.state.ready(1150));
    assert!(a.store.0.is_none());
    assert!(a.grant.is_none());
    Ok(())
}

#[test]
fn logout_revokes_current_bearer_and_drops_local_secrets_before_io_failure() -> Result<(), Failure>
{
    let mut a = worker([Ok(tokens(1)), Ok(me()), Err(Failure::Offline)]);
    a.store.0 = Some("restore".into());
    a.restore(1000)?;
    assert_eq!(a.apply(Command::Logout, 1020), Err(Failure::Offline));
    assert_eq!(a.api.calls[2].0, format!("{API}/auth/device/logout"));
    assert_eq!(a.api.calls[2].1.as_deref(), Some("jwt1"));
    assert!(a.store.0.is_none());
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
    a.store.0 = Some("first".into());
    a.restore(1000)?;
    assert_eq!(a.sync(1550), Err(Failure::Offline));
    assert_eq!(a.store.0.as_deref(), Some("refresh2"));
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
    a.store.0 = Some("old".into());
    assert!(a.restore(1000).is_ok());
    assert!(a.state.attach(&mut official, 1000));
    assert!(!a.state.attach(&mut custom, 1000));
    assert!(matches!(&official, Target::Device{account,..} if *account==ticket()));
    a.api.replies.insert(0, Ok(json!({})));
    assert!(a.apply(Command::SelectServer(server), 1000).is_ok());
    assert!(a.store.0.is_none() && a.state.profile.is_none());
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
    a.store.0 = Some("saved".into());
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
    a.apply(Command::SelectServer(server), 100)?;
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
    worker.store.0 = Some("first".into());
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
    assert!(worker.store.0.is_none());
    assert!(!worker.state.signed_in);
    assert_eq!(worker.api.calls.len(), 2);
}

#[test]
fn mismatched_profile_session_and_invalid_tickets_do_not_authorize_connections() {
    for field in ["session", "relay_token"] {
        let mut profile = me();
        profile[field] = json!("wrong");
        let mut worker = worker([Ok(tokens(1)), Ok(profile)]);
        worker.store.0 = Some("first".into());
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
    a.store.0 = Some("restore".into());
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
    a.store.0 = Some("restore".into());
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
    a.store.0 = Some("restore".into());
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
        a.store.0 = Some("restore".into());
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
    a.store.0 = Some("restore".into());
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
        a.apply(Command::Sms("13900001122".into()), 1063),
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
    a.store.0 = Some("saved".into());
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
    a.store.0 = Some("saved".into());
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
                save: Some(("New".into(), true)),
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
    a.selected = server;
    a.store.0 = Some("old".into());
    a.restore(100)?;
    assert!(a.api.calls.is_empty() && a.store.0.is_none());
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
