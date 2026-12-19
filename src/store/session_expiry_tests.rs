//! Store tests of session expiry (JD-148 STEP-02, REQ-10): every session
//! ends at its lifetime, or after the idle limit without use, whichever
//! comes first; a stream's check is not use (D-07). The fixture's idle
//! limit is the default, 24 hours; these sessions are opened for a week.

use secrecy::SecretString;

use super::super::*;
use super::sign_in::{active_user, now_code, sign_in};
use super::{Fixture, fixture};
use crate::auth::OsRandom;

const WEEK: u32 = 168;
const HOUR: i64 = 3600;

fn refusal(error: Error) -> AdminRefusal {
    match error {
        Error::AdminRefused(refusal) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Alice's web session, opened for a week.
fn web_session(fx: &mut Fixture) -> (SecretString, String, String) {
    let secret = active_user(fx, "alice");
    let code = now_code(fx, &secret);
    let request = SignInRequest {
        code: Some(&code),
        device: None,
        session_hours: WEEK,
    };
    let SignedIn::Session {
        session,
        expires_at,
        idle_expires_at,
        ..
    } = sign_in(fx, "alice", &request).unwrap()
    else {
        panic!("a session");
    };
    (session, expires_at, idle_expires_at)
}

#[test]
fn a_user_session_unused_for_the_idle_limit_ends() {
    let mut fx = fixture();
    let opened = fx.store.now();
    let (session, expires_at, idle) = web_session(&mut fx);
    assert!(expires_at > idle, "{expires_at} {idle}");
    assert!(idle > opened);
    fx.clock.advance(24 * HOUR - 60);
    let checked = fx.store.user_web_session(&session).unwrap();
    // Use moves the idle end on, never the lifetime's.
    assert_eq!(checked.expires_at, expires_at);
    assert!(checked.idle_expires_at > idle);
    fx.clock.advance(24 * HOUR);
    assert_eq!(
        refusal(fx.store.user_web_session(&session).unwrap_err()),
        AdminRefusal::SessionExpired
    );
}

#[test]
fn a_session_kept_in_use_still_ends_at_its_lifetime() {
    let mut fx = fixture();
    let (session, _, _) = web_session(&mut fx);
    for _ in 0..7 {
        fx.clock.advance(23 * HOUR);
        fx.store.user_web_session(&session).unwrap();
    }
    // 161 hours in, used an hour ago: the lifetime ends at 168.
    fx.clock.advance(7 * HOUR);
    assert_eq!(
        refusal(fx.store.user_web_session(&session).unwrap_err()),
        AdminRefusal::SessionExpired
    );
}

#[test]
fn a_streams_check_does_not_count_as_use() {
    let mut fx = fixture();
    let (session, _, idle) = web_session(&mut fx);
    fx.clock.advance(12 * HOUR);
    let held = fx.store.user_web_session_held(&session).unwrap();
    assert_eq!(held.idle_expires_at, idle, "not moved on");
    fx.clock.advance(12 * HOUR);
    assert_eq!(
        refusal(fx.store.user_web_session_held(&session).unwrap_err()),
        AdminRefusal::SessionExpired
    );
    assert!(fx.store.user_web_session(&session).is_err());
}

#[test]
fn a_command_line_session_follows_the_idle_limit_too() {
    let mut fx = fixture();
    let secret = active_user(&mut fx, "alice");
    let code = now_code(&fx, &secret);
    let request = SignInRequest {
        code: Some(&code),
        device: Some("laptop"),
        session_hours: WEEK,
    };
    let SignedIn::Session {
        session, device, ..
    } = sign_in(&mut fx, "alice", &request).unwrap()
    else {
        panic!("a session");
    };
    let device = device.unwrap().credential;
    fx.clock.advance(20 * HOUR);
    fx.store.user_api_session(&device, &session, 30).unwrap();
    fx.clock.advance(20 * HOUR);
    fx.store.user_api_session(&device, &session, 30).unwrap();
    fx.clock.advance(25 * HOUR);
    assert_eq!(
        refusal(
            fx.store
                .user_api_session(&device, &session, 30)
                .unwrap_err()
        ),
        AdminRefusal::SessionExpired
    );
}

#[test]
fn admin_token_sessions_follow_the_lifetime_and_the_idle_limit() {
    let mut fx = fixture();
    let created = fx.store.create_admin_token("ops", &OsRandom).unwrap();
    let secret =
        crate::totp::base32_decode(secrecy::ExposeSecret::expose_secret(&created.totp_secret))
            .unwrap();
    let code = now_code(&fx, &secret);
    let api = fx
        .store
        .admin_login(&created.token, &code, WEEK, &OsRandom)
        .unwrap();
    assert!(api.expires_at > api.idle_expires_at);
    fx.clock.advance(30);
    let code = now_code(&fx, &secret);
    let web = fx
        .store
        .web_login(&created.token, &code, WEEK, &OsRandom)
        .unwrap();
    fx.clock.advance(23 * HOUR);
    fx.store.admin_session(&created.token, &api.token).unwrap();
    let held = fx.store.web_session_held(&web.token).unwrap();
    assert_eq!(held.idle_expires_at, web.idle_expires_at);
    fx.clock.advance(2 * HOUR);
    // The API session was used an hour before the web one's idle end; the
    // web one only checked.
    fx.store.admin_session(&created.token, &api.token).unwrap();
    assert_eq!(
        refusal(fx.store.web_session(&web.token).unwrap_err()),
        AdminRefusal::SessionExpired
    );
    for _ in 0..8 {
        fx.clock.advance(20 * HOUR);
        let _ = fx.store.admin_session(&created.token, &api.token);
    }
    assert_eq!(
        refusal(
            fx.store
                .admin_session(&created.token, &api.token)
                .unwrap_err()
        ),
        AdminRefusal::SessionExpired
    );
}

#[test]
fn the_idle_limit_comes_from_the_configuration() {
    let mut config = crate::Config::default();
    config.admin.auth_session_idle_expiry = 2;
    assert_eq!(Settings::from_config(&config).session_idle_hours, 2);
    assert_eq!(
        Settings::from_config(&crate::Config::default()).session_idle_hours,
        24
    );
}
