use axum::Json;
use axum::extract::State;
use hk_core::kits::project_summary::{
    ProjectExtensionCounts, count_project_extensions as core_count_project_extensions,
};
use hk_core::models::{DiscoveredProject, Project};
use hk_core::scanner;
use serde::Deserialize;

use crate::router::{ApiError, blocking};
use crate::state::WebState;

type Result<T> = std::result::Result<Json<T>, ApiError>;

pub async fn list_projects(State(state): State<WebState>) -> Result<Vec<Project>> {
    blocking(move || {
        let store = state.store.lock();
        let mut projects = store.list_projects()?;
        for p in &mut projects {
            p.exists = std::path::Path::new(&p.path).exists();
        }
        Ok(projects)
    })
    .await
}

#[derive(Deserialize)]
pub struct AddProjectParams {
    pub path: String,
}

pub async fn add_project(
    State(state): State<WebState>,
    Json(params): Json<AddProjectParams>,
) -> Result<Project> {
    blocking(move || hk_core::service::add_project(&state.store.lock(), &params.path)).await
}

#[derive(Deserialize)]
pub struct RemoveProjectParams {
    pub id: String,
}

pub async fn remove_project(
    State(state): State<WebState>,
    Json(params): Json<RemoveProjectParams>,
) -> Result<()> {
    blocking(move || {
        let store = state.store.lock();
        store.delete_project(&params.id)?;
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
pub struct CountExtensionsBody {
    pub path: String,
}

pub async fn count_project_extensions(
    State(state): State<WebState>,
    Json(body): Json<CountExtensionsBody>,
) -> Result<ProjectExtensionCounts> {
    blocking(move || {
        let p = std::path::Path::new(&body.path);
        Ok(core_count_project_extensions(p, &state.adapters))
    })
    .await
}

#[derive(Deserialize)]
pub struct DiscoverProjectsParams {
    pub root_path: String,
}

pub async fn discover_projects(
    State(_state): State<WebState>,
    Json(params): Json<DiscoverProjectsParams>,
) -> Result<Vec<DiscoveredProject>> {
    blocking(move || {
        let root = std::path::Path::new(&params.root_path);
        // Reject root directories: "/" on Unix, "C:\" on Windows
        let root_str = params.root_path.as_str();
        let is_drive_root = hk_core::sanitize::is_windows_abs_path(root_str) && root_str.len() <= 3;
        if root == std::path::Path::new("/") || root.parent().is_none() || is_drive_root {
            return Err(hk_core::HkError::Validation(
                "Cannot scan root directory — choose a more specific path".into(),
            ));
        }
        if !root.is_dir() {
            return Err(hk_core::HkError::Validation(format!(
                "Not a directory: {}",
                params.root_path
            )));
        }
        Ok(scanner::discover_projects(root, 4))
    })
    .await
}
