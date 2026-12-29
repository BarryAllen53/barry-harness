use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::Url;
use serde_json::{Value, json};

use crate::images::{Api, Kind, Reference};

const POLL_EVERY: Duration = Duration::from_secs(10);
const DEADLINE: Duration = Duration::from_hours(1);
const REQUEST_TIMEOUT: Duration = Duration::from_mins(2);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(10);
const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;
const MAX_POLL_FAILURES: u32 = 5;

pub struct Job {
    api: Api,
    model: String,
    prompt: String,
    aspect: Option<String>,
    seconds: Option<u64>,
    resolution: Option<String>,
    first: Option<Reference>,
    last: Option<Reference>,
    target: PathBuf,
    shown: String,
    poll_every: Duration,
    deadline: Duration,
}

impl Job {
    pub fn prepare(session: &str, root: &Path, args: &Value) -> Result<Self, String> {
        let text = |key: &str| {
            args[key]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let prompt = text("prompt").ok_or("prompt must describe the video")?;
        let api = crate::images::registered(session).ok_or(
            "video generation needs a Gemini API key or an OpenRouter compatible provider. Add one in Settings, then try again.",
        )?;
        if retired(&api) {
            return Err(
                "OpenAI closed its video service. Switch to Gemini or an OpenRouter compatible provider to make videos."
                    .to_owned(),
            );
        }
        let model = text("model").unwrap_or_else(|| {
            match api.kind {
                Kind::Gemini => "veo-3.1-generate-preview",
                Kind::OpenAi => "google/veo-3.1",
            }
            .to_owned()
        });
        if !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':'))
        {
            return Err("Invalid model.".to_owned());
        }
        let frame = |key: &str| {
            text(key)
                .map(|name| crate::images::reference(root, &name))
                .transpose()
        };
        let first = frame("first_frame")?;
        let last = frame("last_frame")?;
        if last.is_some() && first.is_none() {
            return Err("last_frame needs a first_frame.".to_owned());
        }
        let shown = text("path").unwrap_or_else(|| {
            format!(
                ".barry/videos/video-{}.mp4",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_millis())
            )
        });
        let mut target = bh_tools::resolve_project_path(root, &shown).map_err(|e| e.message)?;
        if target.extension().is_none() {
            target.set_extension("mp4");
        }
        if target.exists() {
            return Err("Choose a new output file.".to_owned());
        }
        let shown = target
            .strip_prefix(root)
            .unwrap_or(&target)
            .to_string_lossy()
            .replace('\\', "/");
        Ok(Self {
            api,
            model,
            prompt,
            aspect: text("aspect_ratio"),
            seconds: args["seconds"].as_u64(),
            resolution: text("resolution"),
            first,
            last,
            target,
            shown,
            poll_every: POLL_EVERY,
            deadline: DEADLINE,
        })
    }

    pub fn summary(&self) -> String {
        let mut summary = format!("Generate a video with {}", self.model);
        if let Some(seconds) = self.seconds {
            let _ = write!(summary, ", {seconds} seconds");
        }
        if let Some(resolution) = &self.resolution {
            let _ = write!(summary, ", {resolution}");
        }
        if self.first.is_some() {
            summary.push_str(", sending project images to the provider");
        }
        let _ = write!(summary, ", saved to {}", self.shown);
        summary
    }

    pub async fn run(self, progress: impl Fn(&str)) -> Result<String, String> {
        let work = async {
            let url = match self.api.kind {
                Kind::Gemini => self.gemini(&progress).await?,
                Kind::OpenAi => self.compatible(&progress).await?,
            };
            progress("Downloading the video.\n");
            let (bytes, _) =
                crate::images::download(&self.api, &url, MAX_VIDEO_BYTES, DOWNLOAD_TIMEOUT).await?;
            if !is_video(&bytes) {
                return Err("The provider returned something that is not a video.".to_owned());
            }
            let target = self.target.clone();
            tokio::task::spawn_blocking(move || crate::images::save(&target, &bytes))
                .await
                .map_err(|error| error.to_string())??;
            Ok(format!("Saved the generated video to {}.", self.shown))
        };
        tokio::time::timeout(self.deadline, work)
            .await
            .map_err(|_| "The provider did not finish the video within an hour.".to_owned())?
    }

    async fn gemini(&self, progress: &impl Fn(&str)) -> Result<Url, String> {
        let base = self.api.base_url.trim_end_matches('/');
        let mut instance = json!({"prompt": self.prompt});
        for (key, frame) in [("image", &self.first), ("lastFrame", &self.last)] {
            if let Some(frame) = frame {
                instance[key] = json!({"inlineData": {
                    "mimeType": frame.media_type,
                    "data": STANDARD.encode(&frame.data)
                }});
            }
        }
        let mut parameters = json!({});
        if let Some(aspect) = &self.aspect {
            parameters["aspectRatio"] = json!(aspect);
        }
        if let Some(seconds) = self.seconds {
            parameters["durationSeconds"] = json!(seconds.to_string());
        }
        if let Some(resolution) = &self.resolution {
            parameters["resolution"] = json!(resolution);
        }
        let body = json!({"instances": [instance], "parameters": parameters});
        let started = self
            .send(
                &format!("{base}/models/{}:predictLongRunning", self.model),
                Some(&body),
            )
            .await?;
        let name = started["name"]
            .as_str()
            .ok_or("The provider did not start the video.")?;
        progress("The provider accepted the video.\n");
        let job = format!("{base}/{name}");
        let done = self
            .wait(&job, progress, |job| {
                if job["done"] != true {
                    return Ok(false);
                }
                match job["error"]["message"].as_str() {
                    Some(message) => {
                        Err(format!("The provider could not make the video: {message}"))
                    }
                    None => Ok(true),
                }
            })
            .await?;
        let made = &done["response"]["generateVideoResponse"];
        let address = made["generatedSamples"][0]["video"]["uri"].as_str();
        let Some(address) = address else {
            let reason = made["raiMediaFilteredReasons"][0]
                .as_str()
                .unwrap_or("it returned no video");
            return Err(format!("The provider could not make the video: {reason}"));
        };
        Url::parse(address).map_err(|_| "The provider returned an invalid address.".to_owned())
    }

    async fn compatible(&self, progress: &impl Fn(&str)) -> Result<Url, String> {
        let base = self.api.base_url.trim_end_matches('/');
        let mut body = json!({"model": self.model, "prompt": self.prompt});
        if let Some(aspect) = &self.aspect {
            body["aspect_ratio"] = json!(aspect);
        }
        if let Some(seconds) = self.seconds {
            body["duration"] = json!(seconds);
        }
        if let Some(resolution) = &self.resolution {
            body["resolution"] = json!(resolution.replace("4k", "4K"));
        }
        let frames: Vec<Value> = [("first_frame", &self.first), ("last_frame", &self.last)]
            .into_iter()
            .filter_map(|(kind, frame)| {
                let frame = frame.as_ref()?;
                let data = STANDARD.encode(&frame.data);
                Some(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{};base64,{data}", frame.media_type)},
                    "frame_type": kind
                }))
            })
            .collect();
        if !frames.is_empty() {
            body["frame_images"] = json!(frames);
        }
        let started = self.send(&format!("{base}/videos"), Some(&body)).await?;
        let id = started["id"]
            .as_str()
            .ok_or("The provider did not start the video.")?;
        progress("The provider accepted the video.\n");
        let job = format!("{base}/videos/{}", urlencoding::encode(id));
        let done = self
            .wait(&job, progress, |job| match job["status"].as_str() {
                Some("completed") => Ok(true),
                Some(status @ ("failed" | "cancelled" | "expired")) => Err(format!(
                    "The provider could not make the video: {}",
                    job["error"].as_str().unwrap_or(status)
                )),
                _ => Ok(false),
            })
            .await?;
        let address = done["unsigned_urls"][0]
            .as_str()
            .ok_or("The provider finished without a video.")?;
        Url::parse(address).map_err(|_| "The provider returned an invalid address.".to_owned())
    }

    async fn wait(
        &self,
        job: &str,
        progress: &impl Fn(&str),
        finished: impl Fn(&Value) -> Result<bool, String>,
    ) -> Result<Value, String> {
        let mut failures = 0;
        loop {
            tokio::time::sleep(self.poll_every).await;
            match self.send(job, None).await {
                Ok(state) => {
                    if finished(&state)? {
                        return Ok(state);
                    }
                    failures = 0;
                    progress("Still being made.\n");
                }
                Err(error) => {
                    failures += 1;
                    if failures >= MAX_POLL_FAILURES {
                        return Err(error);
                    }
                }
            }
        }
    }

    async fn send(&self, url: &str, body: Option<&Value>) -> Result<Value, String> {
        let client = crate::images::client(REQUEST_TIMEOUT)?;
        let request = match body {
            Some(body) => client.post(url).json(body),
            None => client.get(url),
        };
        let response = self
            .api
            .sign(request)
            .send()
            .await
            .map_err(crate::images::unreachable)?;
        crate::images::answer(response, "video").await
    }
}

fn retired(api: &Api) -> bool {
    Url::parse(&api.base_url).is_ok_and(|url| url.host_str() == Some("api.openai.com"))
}

fn is_video(bytes: &[u8]) -> bool {
    bytes.get(4..8) == Some(b"ftyp") || bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use axum::{
        Json, Router,
        body::Bytes,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use serde_json::{Value, json};

    use super::Job;
    use crate::images::{Api, Kind, register};

    #[derive(Clone, Default)]
    struct Fake {
        base: Arc<Mutex<String>>,
        polls: Arc<AtomicUsize>,
        bodies: Arc<Mutex<Vec<Value>>>,
    }

    const CLIP: &[u8] = b"\0\0\0\x18ftypmp42clip";

    async fn serve() -> (String, Fake) {
        let fake = Fake::default();
        let start = |State(fake): State<Fake>, headers: HeaderMap, Json(body): Json<Value>| async move {
            assert!(
                headers.contains_key("x-goog-api-key") || headers.contains_key("authorization")
            );
            fake.bodies.lock().unwrap().push(body);
            Json(json!({"name": "operations/one", "id": "one", "status": "pending"}))
        };
        let poll = |State(fake): State<Fake>| async move {
            let base = fake.base.lock().unwrap().clone();
            let done = fake.polls.fetch_add(1, Ordering::SeqCst) > 0;
            Json(json!({
                "done": done,
                "status": if done { "completed" } else { "in_progress" },
                "unsigned_urls": [format!("{base}/clip")],
                "response": {"generateVideoResponse": {"generatedSamples": [
                    {"video": {"uri": format!("{base}/clip")}}
                ]}}
            }))
        };
        let router = Router::new()
            .route("/models/{model}", post(start))
            .route("/videos", post(start))
            .route("/operations/one", get(poll))
            .route("/videos/one", get(poll))
            .route("/clip", get(|| async { Bytes::from_static(CLIP) }))
            .with_state(fake.clone());
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        fake.base.lock().unwrap().clone_from(&base);
        tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        (base, fake)
    }

    #[tokio::test]
    async fn a_video_is_started_awaited_and_saved() {
        for (kind, session) in [
            (Kind::Gemini, "video-gemini"),
            (Kind::OpenAi, "video-router"),
        ] {
            let (base, fake) = serve().await;
            let root = tempfile::tempdir().unwrap();
            register(
                session,
                Some(Api {
                    kind,
                    base_url: base,
                    key: Some("secret".to_owned()),
                }),
            );
            let args = json!({"prompt": "a kite", "seconds": 8, "aspect_ratio": "16:9", "path": "out/kite"});
            let mut job = Job::prepare(session, root.path(), &args).unwrap();
            assert!(job.summary().contains("8 seconds"), "{}", job.summary());
            job.poll_every = Duration::from_millis(5);
            let text = job.run(|_| {}).await.unwrap();
            assert!(text.contains("out/kite.mp4"), "{text}");
            assert_eq!(
                std::fs::read(root.path().join("out/kite.mp4")).unwrap(),
                CLIP
            );
            assert_eq!(fake.polls.load(Ordering::SeqCst), 2);
            let body = fake.bodies.lock().unwrap()[0].to_string();
            assert!(body.contains("a kite"), "{body}");
            assert!(body.contains("16:9"), "{body}");
            assert!(
                Job::prepare(
                    session,
                    root.path(),
                    &json!({"prompt": "x", "path": "out/kite.mp4"})
                )
                .is_err()
            );
            register(session, None);
        }
    }

    struct Attempt {
        root: tempfile::TempDir,
        job: Job,
        polls: Arc<AtomicUsize>,
    }

    impl Attempt {
        async fn finish(self) -> (Result<String, String>, bool, usize) {
            let outcome = self.job.run(|_| {}).await;
            let saved = self.root.path().join("clip.mp4").exists();
            (outcome, saved, self.polls.load(Ordering::SeqCst))
        }
    }

    async fn attempt(kind: Kind, start: (u16, Value), polls: Vec<(u16, Value)>) -> Attempt {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let reply =
            |(status, body): (u16, Value)| (StatusCode::from_u16(status).unwrap(), Json(body));
        let started = move || async move { reply(start.clone()) };
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", socket.local_addr().unwrap());
        let base = base_url.clone();
        let poll = move || async move {
            let at = seen.fetch_add(1, Ordering::SeqCst);
            let (status, mut body) = polls[at.min(polls.len() - 1)].clone();
            if let Some(address) = body["unsigned_urls"][0].as_str() {
                body["unsigned_urls"] = json!([address.replace("BASE", &base)]);
            }
            reply((status, body))
        };
        let router = Router::new()
            .route("/models/{model}", post(started.clone()))
            .route("/videos", post(started))
            .route("/operations/one", get(poll.clone()))
            .route("/videos/one", get(poll))
            .route("/clip", get(|| async { Bytes::from_static(CLIP) }))
            .route("/page", get(|| async { "<html>not a clip</html>" }));
        tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        let session = format!("video-attempt-{}", NEXT.fetch_add(1, Ordering::SeqCst));
        let api = Api {
            kind,
            base_url,
            key: None,
        };
        register(&session, Some(api));
        let root = tempfile::tempdir().unwrap();
        let args = json!({"prompt": "a kite", "path": "clip.mp4"});
        let mut job = Job::prepare(&session, root.path(), &args).unwrap();
        register(&session, None);
        job.poll_every = Duration::from_millis(5);
        Attempt {
            root,
            job,
            polls: count,
        }
    }

    fn accepted() -> (u16, Value) {
        (200, json!({"name": "operations/one", "id": "one"}))
    }

    #[tokio::test]
    async fn a_refused_or_failed_video_gives_the_reason_and_saves_nothing() {
        let refused = (400, json!({"error": {"message": "no money left"}}));
        let cases = [
            (Kind::OpenAi, refused.clone(), json!({}), "no money left"),
            (Kind::Gemini, refused, json!({}), "no money left"),
            (Kind::OpenAi, (200, json!({})), json!({}), "did not start"),
            (
                Kind::OpenAi,
                accepted(),
                json!({"status": "failed", "error": "bad prompt"}),
                "bad prompt",
            ),
            (
                Kind::OpenAi,
                accepted(),
                json!({"status": "expired"}),
                "expired",
            ),
            (
                Kind::OpenAi,
                accepted(),
                json!({"status": "completed"}),
                "without a video",
            ),
            (
                Kind::Gemini,
                accepted(),
                json!({"done": true, "error": {"message": "overloaded"}}),
                "overloaded",
            ),
            (
                Kind::Gemini,
                accepted(),
                json!({"done": true, "response": {"generateVideoResponse": {
                    "raiMediaFilteredReasons": ["it was filtered"]
                }}}),
                "it was filtered",
            ),
        ];
        for (kind, start, state, reason) in cases {
            let (outcome, saved, _) = attempt(kind, start, vec![(200, state)])
                .await
                .finish()
                .await;
            let error = outcome.unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert!(!saved, "{reason}");
        }
    }

    #[tokio::test]
    async fn only_a_real_video_from_a_safe_address_is_saved() {
        for (path, reason) in [("/page", "not a video"), ("/missing", "404")] {
            let finished = json!({"status": "completed", "unsigned_urls": [format!("BASE{path}")]});
            let attempt = attempt(Kind::OpenAi, accepted(), vec![(200, finished)]).await;
            let (outcome, saved, _) = attempt.finish().await;
            let error = outcome.unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert!(!saved, "{path}");
        }
        let outside = json!({"status": "completed", "unsigned_urls": ["http://example.com/clip"]});
        let (outcome, saved, _) = attempt(Kind::OpenAi, accepted(), vec![(200, outside)])
            .await
            .finish()
            .await;
        assert!(outcome.unwrap_err().contains("not secure"));
        assert!(!saved);
    }

    #[tokio::test]
    async fn short_outages_are_waited_out_but_lasting_ones_end_the_job() {
        let outage = (503, json!({"error": {"message": "try later"}}));
        let mut polls = vec![outage.clone(); 4];
        polls.push((200, json!({"status": "failed", "error": "reached the end"})));
        let (outcome, _, polled) = attempt(Kind::OpenAi, accepted(), polls)
            .await
            .finish()
            .await;
        assert!(outcome.unwrap_err().contains("reached the end"));
        assert_eq!(polled, 5);
        let (outcome, _, polled) = attempt(Kind::OpenAi, accepted(), vec![outage])
            .await
            .finish()
            .await;
        assert!(outcome.unwrap_err().contains("try later"));
        assert_eq!(polled, 5);
    }

    #[tokio::test]
    async fn a_video_that_never_finishes_is_given_up() {
        let waiting = vec![(200, json!({"status": "in_progress"}))];
        let mut attempt = attempt(Kind::OpenAi, accepted(), waiting).await;
        attempt.job.deadline = Duration::from_secs(1);
        let (outcome, saved, polled) = attempt.finish().await;
        assert!(outcome.unwrap_err().contains("did not finish"));
        assert!(polled > 1);
        assert!(!saved);
    }

    #[test]
    fn a_job_that_cannot_work_is_refused_before_it_costs_money() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("note.png"), "text").unwrap();
        register(
            "video-refused",
            Some(Api {
                kind: Kind::Gemini,
                base_url: "http://127.0.0.1:9".to_owned(),
                key: None,
            }),
        );
        for args in [
            json!({}),
            json!({"prompt": "  "}),
            json!({"prompt": "x", "model": "a b"}),
            json!({"prompt": "x", "last_frame": "note.png"}),
            json!({"prompt": "x", "first_frame": "note.png"}),
            json!({"prompt": "x", "first_frame": "missing.png"}),
            json!({"prompt": "x", "path": "../outside.mp4"}),
        ] {
            assert!(
                Job::prepare("video-refused", root.path(), &args).is_err(),
                "{args}"
            );
        }
        register("video-refused", None);
    }

    #[test]
    fn the_closed_openai_service_is_explained() {
        let root = tempfile::tempdir().unwrap();
        register(
            "video-openai",
            Some(Api {
                kind: Kind::OpenAi,
                base_url: "https://api.openai.com/v1".to_owned(),
                key: None,
            }),
        );
        let refused = Job::prepare("video-openai", root.path(), &json!({"prompt": "x"}));
        assert!(refused.err().unwrap().contains("OpenAI closed"));
        register("video-openai", None);
        assert!(Job::prepare("video-openai", root.path(), &json!({"prompt": "x"})).is_err());
    }
}
