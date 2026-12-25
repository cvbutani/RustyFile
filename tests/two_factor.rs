mod helpers;

use helpers::TestApp;
use totp_rs::{Algorithm, Secret, TOTP};

fn totp_code(secret: &str) -> String {
    totp_code_offset(secret, 0)
}

fn totp_code_offset(secret: &str, offset_steps: i64) -> String {
    let totp = TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        Secret::Encoded(secret.to_string()).to_bytes().unwrap(),
        Some("RustyDrive".into()),
        "admin".into(),
    )
    .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let step = (now / 30) as i64 + offset_steps;
    totp.generate((step as u64) * 30)
}

fn token_from_response(resp: &reqwest::Response) -> String {
    let cookie = resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("Set-Cookie missing")
        .to_str()
        .unwrap();
    cookie
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("rustyfile_token=")
        .unwrap()
        .to_string()
}

async fn login(app: &TestApp, body: serde_json::Value) -> reqwest::Response {
    app.client
        .post(app.url("/api/auth/login"))
        .json(&body)
        .send()
        .await
        .expect("Failed to login")
}

#[tokio::test]
async fn password_change_flow() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/password"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({
            "current_password": "wrong",
            "new_password": "newpassword123"
        }))
        .send()
        .await
        .expect("Failed to change password");
    assert_eq!(resp.status(), 401);

    let resp = app
        .client
        .post(app.url("/api/auth/password"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({
            "current_password": "supersecure1",
            "new_password": "newpassword123"
        }))
        .send()
        .await
        .expect("Failed to change password");
    assert_eq!(resp.status(), 204);

    let resp = login(
        &app,
        serde_json::json!({ "username": "admin", "password": "supersecure1" }),
    )
    .await;
    assert_eq!(resp.status(), 401, "old password must stop working");

    let resp = login(
        &app,
        serde_json::json!({ "username": "admin", "password": "newpassword123" }),
    )
    .await;
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn two_factor_enable_login_and_recovery() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    // Setup returns a base32 secret and an otpauth URI.
    let resp = app
        .client
        .post(app.url("/api/auth/2fa/setup"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "password": "supersecure1" }))
        .send()
        .await
        .expect("Failed to start 2FA setup");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let secret = body["secret"].as_str().unwrap().to_string();
    assert!(body["otpauth_uri"]
        .as_str()
        .unwrap()
        .starts_with("otpauth://totp/"));

    // Confirm with a valid code; recovery codes are returned once.
    let code = totp_code(&secret);
    let resp = app
        .client
        .post(app.url("/api/auth/2fa/enable"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await
        .expect("Failed to enable 2FA");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let codes = body["recovery_codes"].as_array().unwrap();
    assert_eq!(codes.len(), 8);
    let recovery_code = codes[0].as_str().unwrap().to_string();

    // No OTP: rejected.
    let resp = login(
        &app,
        serde_json::json!({ "username": "admin", "password": "supersecure1" }),
    )
    .await;
    assert_eq!(resp.status(), 401);

    // Wrong OTP: rejected.
    let wrong = if totp_code(&secret) == "000000" {
        "111111"
    } else {
        "000000"
    };
    let resp = login(
        &app,
        serde_json::json!({ "username": "admin", "password": "supersecure1", "otp": wrong }),
    )
    .await;
    assert_eq!(resp.status(), 401);

    // Valid OTP: accepted (next time-step; the enable code's step is consumed).
    let login_resp = login(
        &app,
        serde_json::json!({
            "username": "admin",
            "password": "supersecure1",
            "otp": totp_code_offset(&secret, 1)
        }),
    )
    .await;
    assert_eq!(login_resp.status(), 200);

    // Reusing the same TOTP code is rejected.
    let replay = login(
        &app,
        serde_json::json!({
            "username": "admin",
            "password": "supersecure1",
            "otp": totp_code_offset(&secret, 1)
        }),
    )
    .await;
    assert_eq!(replay.status(), 401);

    // Recovery code works exactly once.
    let resp = login(
        &app,
        serde_json::json!({
            "username": "admin",
            "password": "supersecure1",
            "recovery_code": recovery_code
        }),
    )
    .await;
    assert_eq!(resp.status(), 200);

    let resp = login(
        &app,
        serde_json::json!({
            "username": "admin",
            "password": "supersecure1",
            "recovery_code": recovery_code
        }),
    )
    .await;
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn disable_two_factor() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/2fa/setup"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "password": "supersecure1" }))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let secret = body["secret"].as_str().unwrap().to_string();

    let enable_resp = app
        .client
        .post(app.url("/api/auth/2fa/enable"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "code": totp_code(&secret) }))
        .send()
        .await
        .unwrap();
    assert_eq!(enable_resp.status(), 200);
    let enable_body: serde_json::Value = enable_resp.json().await.unwrap();
    let recovery_code = enable_body["recovery_codes"][0]
        .as_str()
        .unwrap()
        .to_string();

    // Enabling 2FA revokes earlier sessions; log in again for a fresh session.
    let login_resp = login(
        &app,
        serde_json::json!({
            "username": "admin",
            "password": "supersecure1",
            "otp": totp_code_offset(&secret, 1)
        }),
    )
    .await;
    assert_eq!(login_resp.status(), 200);
    let fresh_jwt = token_from_response(&login_resp);

    let resp = app
        .client
        .post(app.url("/api/auth/2fa/disable"))
        .bearer_auth(&fresh_jwt)
        .json(&serde_json::json!({
            "password": "supersecure1",
            "recovery_code": recovery_code
        }))
        .send()
        .await
        .expect("Failed to disable 2FA");
    assert_eq!(resp.status(), 204);

    // Login works without an OTP again.
    let resp = login(
        &app,
        serde_json::json!({ "username": "admin", "password": "supersecure1" }),
    )
    .await;
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn api_token_cannot_manage_two_factor() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "name": "phone", "password": "supersecure1" }))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let token = body["token"].as_str().unwrap();

    let resp = app
        .client
        .post(app.url("/api/auth/2fa/setup"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "password": "supersecure1" }))
        .send()
        .await
        .expect("Failed to call setup");
    assert_eq!(resp.status(), 403);

    let resp = app
        .client
        .post(app.url("/api/auth/password"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "current_password": "supersecure1",
            "new_password": "newpassword123"
        }))
        .send()
        .await
        .expect("Failed to change password");
    assert_eq!(resp.status(), 403);
}
