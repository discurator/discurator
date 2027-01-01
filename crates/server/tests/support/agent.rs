//! A real server on a socket, and a hand-driven Agent to connect to it, for
//! the Agent WebSocket's tests.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{Router, http::StatusCode};
use discurator_protocol::{AgentMessage, Hello, Job, ServerMessage, Welcome};
use discurator_server::{
    AppState,
    agents::{self, NewAgent},
    auth::{self, Auth, Identity, session},
    connections::{Connections, Heartbeat},
    drive_offsets::OffsetList,
    router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use sqlx::PgPool;
use tokio::net::{TcpSocket, TcpStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        self, Message,
        client::IntoClientRequest,
        protocol::{
            CloseFrame,
            frame::{
                Frame,
                coding::{Data, OpCode},
            },
        },
    },
};

use super::{Browser, EventStream};

/// The server, listening on a real socket.
pub struct Server {
    pub address: SocketAddr,
    pub state: AppState,
    /// A signed-in User's session cookie, for REST and SSE.
    pub cookie: String,
    /// The one it answers with. Making one takes half a second in a debug
    /// build, on the thread that a test's server and Agents share (#1269),
    /// so every browser has a clone of it.
    router: Router,
}

impl Server {
    pub async fn start(pool: &PgPool, heartbeat: Heartbeat) -> Self {
        Self::start_with(pool, heartbeat, OffsetList::default()).await
    }

    /// A server that looks Drives' read offsets up in `drive_offsets`.
    pub async fn start_with(
        pool: &PgPool,
        heartbeat: Heartbeat,
        drive_offsets: OffsetList,
    ) -> Self {
        Self::start_configured(pool, heartbeat, drive_offsets, |_| {}).await
    }

    /// A server with `configure` applied to its state (an image store,
    /// say).
    #[allow(dead_code)]
    pub async fn start_configured(
        pool: &PgPool,
        heartbeat: Heartbeat,
        drive_offsets: OffsetList,
        configure: impl FnOnce(&mut AppState),
    ) -> Self {
        let mut state = AppState {
            db: pool.clone(),
            auth: Arc::new(Auth {
                dev_sign_in: true,
                ..Auth::default()
            }),
            events: Default::default(),
            connections: Connections::new(heartbeat),
            drive_offsets: drive_offsets.into(),
            musicbrainz: super::no_musicbrainz(),
            discogs: super::no_discogs(),
            secret_key: None,
            images: Default::default(),
            transfer_spool: Default::default(),
            cover_art_archive: super::no_cover_art_archive(),
            apple_music: super::no_apple_music(),
            following: Default::default(),
        };
        configure(&mut state);
        // Its connections hold little, where they would grow to several MB,
        // so that a file it stops sending stops arriving (#1400).
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_send_buffer_size(64 << 10).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(1024).unwrap();
        let address = listener.local_addr().unwrap();
        let router = router(state.clone());
        tokio::spawn(axum::serve(listener, router.clone()).into_future());

        let user = auth::sign_in(
            pool,
            &Identity {
                issuer: "https://idp.example.test".to_owned(),
                subject: "kim".to_owned(),
                name: "Kim".to_owned(),
                email: None,
            },
        )
        .await
        .unwrap();
        // Administrator, so the Administrator-only routes are reached too.
        discurator_server::users::set_admin(pool, user.id, true)
            .await
            .unwrap();
        let token = session::create(pool, user.id, super::SESSION_LIFETIME)
            .await
            .unwrap();
        Self {
            address,
            state,
            cookie: format!("{}={token}", session::COOKIE),
            router,
        }
    }

    /// A browser with the User's session, talking to the same state.
    pub fn browser(&self) -> Browser {
        let mut browser = Browser::new(self.router.clone());
        let (name, value) = self.cookie.split_once('=').unwrap();
        browser.cookies.insert(name.to_owned(), value.to_owned());
        browser
    }

    pub async fn events(&self) -> EventStream {
        let mut stream = EventStream::open(&self.router, &self.cookie, None).await;
        // The id-only event a fresh stream starts with.
        assert_eq!(stream.next().await.data, None);
        stream
    }

    /// Register an Agent; returns its id and token.
    pub async fn register(&self, name: &str) -> (i64, String) {
        let (agent, token) = agents::create(
            &self.state.db,
            NewAgent {
                name: name.to_owned(),
                can_rip: true,
                can_host_media_libraries: false,
            },
        )
        .await
        .unwrap();
        (agent.id, token.into_string())
    }

    /// Open the socket with `token`, without saying hello.
    pub async fn open(&self, token: Option<&str>) -> Result<TestAgent, tungstenite::Error> {
        let mut request = format!("ws://{}/api/agent/ws", self.address)
            .into_client_request()
            .unwrap();
        if let Some(token) = token {
            request
                .headers_mut()
                .insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        let (socket, _) = connect_async(request).await?;
        Ok(TestAgent { socket })
    }

    /// Connect with `token` and say hello; returns the Agent and the
    /// server's welcome.
    pub async fn connect(&self, token: &str) -> (TestAgent, Welcome) {
        let mut agent = self.open(Some(token)).await.unwrap();
        agent
            .send(&AgentMessage::Hello(Hello::new("0.0.0-test")))
            .await;
        match agent.receive().await {
            ServerMessage::Welcome(welcome) => (agent, welcome),
            other => panic!("expected a welcome, got {other:?}"),
        }
    }

    pub async fn agent_record(&self, id: i64) -> Value {
        let response = self.browser().get(&format!("/api/agents/{id}")).await;
        assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
        response.body
    }
}

/// A hand-driven Agent.
pub struct TestAgent {
    pub socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl TestAgent {
    pub async fn send(&mut self, message: &AgentMessage) {
        self.send_text(&serde_json::to_string(message).unwrap())
            .await;
    }

    pub async fn send_text(&mut self, text: &str) {
        self.socket.send(Message::text(text)).await.unwrap();
    }

    /// Send one text message of `bytes` bytes in two frames, neither longer
    /// than a frame may be.
    pub async fn send_in_two_frames(&mut self, bytes: usize) {
        let first = bytes / 2;
        for (part, opcode, last) in [
            (first, Data::Text, false),
            (bytes - first, Data::Continue, true),
        ] {
            let frame = Frame::message("x".repeat(part), OpCode::Data(opcode), last);
            self.socket.send(Message::Frame(frame)).await.unwrap();
        }
    }

    /// Returns once the server has handled every message sent before, for
    /// messages that have no answer (#288). The server reads one message at
    /// a time and handles it before it reads the next, and tungstenite
    /// answers a ping as the server reads it, so the pong comes after the
    /// rest. Fails on a message from the server in between, rather than lose
    /// it.
    pub async fn handled(&mut self) {
        let payload = b"handled".to_vec();
        self.socket
            .send(Message::Ping(payload.clone().into()))
            .await
            .unwrap();
        loop {
            match self.frame().await {
                Message::Pong(answer) if answer.as_ref() == payload.as_slice() => return,
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("expected the pong, got {other:?}"),
            }
        }
    }

    /// The next message from the server, skipping pings.
    pub async fn receive(&mut self) -> ServerMessage {
        loop {
            match self.frame().await {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("expected a message, got {other:?}"),
            }
        }
    }

    /// The next job, now running. Like an Agent, it asks again only once it
    /// has been answered: to the server, one that asks while it has a job has
    /// let go of it (#1313).
    pub async fn take_job(&mut self) -> Job {
        for _ in 0..200 {
            self.send(&AgentMessage::TakeJob).await;
            loop {
                match self.receive().await {
                    ServerMessage::Job(job) => return job,
                    ServerMessage::NoJob => break,
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no job came");
    }

    /// The close frame the server sends next, skipping pings.
    pub async fn closed(&mut self) -> CloseFrame {
        loop {
            match self.frame().await {
                Message::Close(Some(frame)) => return frame,
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("expected a close, got {other:?}"),
            }
        }
    }

    pub async fn frame(&mut self) -> Message {
        tokio::time::timeout(Duration::from_secs(5), self.socket.next())
            .await
            .expect("nothing from the server within 5 seconds")
            .expect("the connection ended")
            .unwrap()
    }
}

/// The status of an upgrade the server refused, and its body.
pub fn refusal(error: tungstenite::Error) -> (StatusCode, Value) {
    match error {
        tungstenite::Error::Http(response) => {
            let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
            let body = serde_json::from_slice(response.body().as_deref().unwrap()).unwrap();
            (status, body)
        }
        other => panic!("expected an HTTP refusal, got {other}"),
    }
}
