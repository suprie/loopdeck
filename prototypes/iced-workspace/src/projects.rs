use directories::{BaseDirs, ProjectDirs};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fmt, fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
}

impl fmt::Display for Project {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.name)
    }
}

#[derive(Default, Deserialize)]
struct Registry {
    #[serde(default)]
    projects: Vec<Project>,
}

pub fn registered() -> Result<Vec<Project>, String> {
    let config_dir = ProjectDirs::from("com", "loopdeck", "LoopDeck")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .or_else(|| BaseDirs::new().map(|dirs| dirs.home_dir().join(".config/loopdeck")))
        .ok_or("Could not locate the LoopDeck project registry.")?;

    let registry = match fs::read_to_string(config_dir.join("config.yaml")) {
        Ok(contents) => serde_yaml::from_str::<Registry>(&contents)
            .or_else(|primary| {
                fs::read_to_string(config_dir.join("config.yaml.bak"))
                    .ok()
                    .and_then(|backup| serde_yaml::from_str(&backup).ok())
                    .ok_or(primary)
            })
            .map_err(|error| format!("Could not read the LoopDeck project registry: {error}"))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Registry::default(),
        Err(error) => {
            return Err(format!(
                "Could not open the LoopDeck project registry: {error}"
            ));
        }
    };

    let mut projects: Vec<_> = registry
        .projects
        .into_iter()
        .filter_map(|mut project| {
            project.path = project.path.canonicalize().ok()?;
            project.path.is_dir().then_some(project)
        })
        .collect();
    projects.sort_by_key(|project| project.name.to_lowercase());
    let mut seen_paths = HashSet::new();
    projects.retain(|project| seen_paths.insert(project.path.clone()));
    Ok(projects)
}

pub fn open(path: &Path) -> Result<Project, String> {
    let path = path
        .canonicalize()
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    if !path.is_dir() {
        return Err(format!("{} is not a folder.", path.display()));
    }

    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Ok(Project { name, path })
}
