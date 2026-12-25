mod helpers;

use helpers::TestApp;

fn token_from_cookie(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("Set-Cookie missing")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("rustyfile_token=")
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn logout_revokes_the_session_token() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/logout"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn refresh_rotates_the_session_key() {
    let app = TestApp::spawn().await;
    let old = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(&old)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let new = token_from_cookie(&resp);

    let old_use = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&old)
        .send()
        .await
        .unwrap();
    assert_eq!(old_use.status(), 401);

    let new_use = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&new)
        .send()
        .await
        .unwrap();
    assert_eq!(new_use.status(), 200);
}

#[tokio::test]
async fn stale_rotated_jwt_cannot_logout_current_session() {
    let app = TestApp::spawn().await;
    let old = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(&old)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let new = token_from_cookie(&resp);

    let logout = app
        .client
        .post(app.url("/api/auth/logout"))
        .bearer_auth(&old)
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), 200);

    let still = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&new)
        .send()
        .await
        .unwrap();
    assert_eq!(still.status(), 200);
}

#[tokio::test]
async fn reusing_rotated_jwt_revokes_session_family() {
    let app = TestApp::spawn().await;
    let old = app.create_admin().await;

    let rotated = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(&old)
        .send()
        .await
        .unwrap();
    assert_eq!(rotated.status(), 200);
    let new = token_from_cookie(&rotated);

    let replay = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(&old)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), 401);

    let after = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&new)
        .send()
        .await
        .unwrap();
    assert_eq!(after.status(), 401);
}

#[tokio::test]
async fn password_change_revokes_sessions_and_api_tokens() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let created: serde_json::Value = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "name": "phone", "password": "supersecure1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let api_token = created["token"].as_str().unwrap();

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
        .unwrap();
    assert_eq!(resp.status(), 204);

    let old_session = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap();
    assert_eq!(old_session.status(), 401);

    let old_api_token = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(api_token)
        .send()
        .await
        .unwrap();
    assert_eq!(old_api_token.status(), 401);
}

#[tokio::test]
async fn login_with_valid_credentials() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;

    let body = serde_json::json!({
        "username": "admin",
        "password": "supersecure1"
    });

    let resp = app
        .client
        .post(app.url("/api/auth/login"))
        .json(&body)
        .send()
        .await
        .expect("Failed to send login request");

    assert_eq!(resp.status(), 200);

    let cookie = resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("Response should contain a Set-Cookie header");
    let cookie_str = cookie.to_str().unwrap();
    assert!(
        cookie_str.contains("rustyfile_token="),
        "Cookie should contain rustyfile_token"
    );

    let json: serde_json::Value = resp.json().await.expect("Failed to parse login response");
    assert!(
        json["user"].is_object(),
        "Response should contain a user object"
    );
    assert_eq!(json["user"]["username"], "admin");
}

#[tokio::test]
async fn login_with_wrong_password() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;

    let body = serde_json::json!({
        "username": "admin",
        "password": "wrongpassword"
    });

    let resp = app
        .client
        .post(app.url("/api/auth/login"))
        .json(&body)
        .send()
        .await
        .expect("Failed to send login request");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn protected_route_without_token() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;

    let resp = app
        .client
        .get(app.url("/api/fs"))
        .send()
        .await
        .expect("Failed to send unauthenticated request");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn refresh_returns_new_token() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send refresh request");

    assert_eq!(resp.status(), 200);

    let cookie = resp
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("Refresh response should contain a Set-Cookie header");
    let cookie_str = cookie.to_str().unwrap();
    let new_token = cookie_str
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("rustyfile_token=")
        .expect("Cookie should start with rustyfile_token=");
    assert!(!new_token.is_empty(), "New token should not be empty");
}
