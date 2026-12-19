use super::AppState;
use hk_core::kits::project_summary::{
    ProjectExtensionCounts, count_project_extensions as core_count_project_extensions,
};
use hk_core::{HkError, models::*, scanner};
use tauri::State;

#[tauri::command]
pub fn list_projects(state: State<AppState>) -> Result<Vec<Project>, HkError> {
    let store = state.store.lock();
    let mut projects = store.list_projects()?;
    for p in &mut projects {
        p.exists = std::path::Path::new(&p.path).exists();
    }
    Ok(projects)
}

#[tauri::command]
pub fn add_project(state: State<AppState>, path: String) -> Result<Project, HkError> {
    hk_core::service::add_project(&state.store.lock(), &path)
}

#[tauri::command]
pub fn remove_project(state: State<AppState>, id: String) -> Result<(), HkError> {
    let store = state.store.lock();
    store.delete_project(&id)
}

#[tauri::command]
pub fn count_project_extensions(
    state: State<AppState>,
    path: String,
) -> Result<ProjectExtensionCounts, HkError> {
    let p = std::path::Path::new(&path);
    Ok(core_count_project_extensions(p, &state.adapters))
}

#[tauri::command]
pub fn discover_projects(root_path: String) -> Result<Vec<DiscoveredProject>, HkError> {
    let root = std::path::Path::new(&root_path);
    if root == std::path::Path::new("/") || root.parent().is_none() {
        return Err(HkError::Validation(
            "Cannot scan root directory — choose a more specific path".into(),
        ));
    }
    if !root.is_dir() {
        return Err(HkError::Validation(format!(
            "Not a directory: {}",
            root_path
        )));
    }
    Ok(scanner::discover_projects(root, 4))
}
