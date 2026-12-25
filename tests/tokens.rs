mod helpers;

use helpers::TestApp;

/// Creates a token through the API with a session JWT and returns the full
/// creation response (including the one-time plaintext `token`).
async fn create_token(app: &TestApp, jwt: &str, name: &str) -> serde_json::Value {
    let resp = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(jwt)
        .json(&serde_json::json!({ "name": name, "password": "supersecure1" }))
        .send()
        .await
        .expect("Failed to create token");

    assert_eq!(resp.status(), 201, "token creation should return 201");
    resp.json().await.expect("Failed to parse token response")
}

#[tokio::test]
async fn api_token_authenticates_file_requests() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;
    let token = created["token"].as_str().expect("token missing");

    assert!(
        token.starts_with("rf_"),
        "token should carry the rf_ prefix"
    );

    let resp = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to send request");

    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn listed_tokens_never_expose_the_secret() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;

    let resp = app
        .client
        .get(app.url("/api/tokens"))
        .bearer_auth(&jwt)
        .send()
        .await
        .expect("Failed to list tokens");
    assert_eq!(resp.status(), 200);

    let body: serde_json::Value = resp.json().await.expect("Failed to parse list response");
    let token = &body["tokens"][0];
    assert!(token.get("token").is_none(), "plaintext must not be listed");
    assert!(token.get("token_hash").is_none(), "hash must not be listed");
    assert!(token["prefix"].as_str().unwrap().starts_with("rf_"));
    assert_eq!(token["id"], created["id"]);
}

#[tokio::test]
async fn revoked_token_is_rejected() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;
    let token = created["token"].as_str().unwrap().to_string();
    let id = created["id"].as_i64().unwrap();

    let resp = app
        .client
        .delete(app.url(&format!("/api/tokens/{id}")))
        .bearer_auth(&jwt)
        .send()
        .await
        .expect("Failed to revoke token");
    assert_eq!(resp.status(), 204);

    let resp = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn expired_token_is_rejected() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;
    let token = created["token"].as_str().unwrap().to_string();

    // Force expiry directly in the database (the API only creates future
    // expiries).
    let conn = app.db.get().await.expect("Failed to get DB connection");
    conn.interact(|conn| {
        conn.execute("UPDATE api_tokens SET expires_at = 0", [])?;
        Ok::<_, rusqlite::Error>(())
    })
    .await
    .expect("DB interact failed")
    .expect("Failed to expire token");

    let resp = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn api_token_cannot_refresh_a_session() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;
    let token = created["token"].as_str().unwrap();

    let resp = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to send refresh request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn token_endpoints_require_auth() {
    let app = TestApp::spawn().await;
    let resp = app
        .client
        .get(app.url("/api/tokens"))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn api_token_cannot_create_tokens() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;
    let token = created["token"].as_str().unwrap();

    let resp = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "name": "second", "password": "supersecure1" }))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 403);
}

#[tokio::test]
async fn token_name_is_required() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(&jwt)
        .json(&serde_json::json!({ "name": "   ", "password": "supersecure1" }))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn using_a_token_records_last_used() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;
    let created = create_token(&app, &jwt, "phone").await;
    let token = created["token"].as_str().unwrap();

    let _ = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to send request");

    let resp = app
        .client
        .get(app.url("/api/tokens"))
        .bearer_auth(&jwt)
        .send()
        .await
        .expect("Failed to list tokens");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(
        body["tokens"][0]["last_used_at"].is_number(),
        "last_used_at should be recorded after use"
    );
}
