use std::time::Duration;

use tauri::{AppHandle, Manager};

use crate::commands::AppState;

const FIRST_CHECK: Duration = Duration::from_mins(1);
const EVERY: Duration = Duration::from_mins(30);

pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            let state = app.state::<AppState>();
            state.catalog().refresh_public();
            if crate::catalog::collect(&app, state.inner()).await.is_err() {
                tracing::warn!("the model prices could not be refreshed");
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}
