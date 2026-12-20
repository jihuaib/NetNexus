//! Portable version-one project manifests use relative paths only. External
//! caches are never executed or trusted; the local descriptor cache is rebuilt.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use std::io::Cursor;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const MANIFEST_VERSION: u32 = 1;
const MANIFEST: &str = "manifest.json";
const PROTO_DIR: &str = "protos";

fn name(raw: &str) -> Result<String> {
    let name = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let name: String = name.trim_start_matches('.').chars().take(80).collect();
    ensure!(
        !name.trim_matches([' ', '.']).is_empty() && !name.chars().any(char::is_control),
        "请输入有效的工程名称"
    );
    Ok(name)
}

#[derive(Serialize, Deserialize)]
struct Project {
    manifest: Value,
    sources: Sources,
}

impl Project {
    fn record(&self) -> Value {
        let m = &self.manifest;
        json!({"name":m["name"],"directory":m["name"],"createdAt":m["createdAt"],"updatedAt":m["updatedAt"],
            "fileCount":self.sources.files.len(),"services":m["services"],"summary":m["summary"]})
    }

    fn build(name: &str, sources: Sources, registry: &Registry) -> Self {
        let catalog = registry.catalog();
        let services: Vec<_> = catalog["services"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| &s["fullName"])
            .collect();
        let now = Utc::now().to_rfc3339();
        let manifest = json!({"version":MANIFEST_VERSION,"name":name,"createdAt":now,"updatedAt":now,
            "requestedFiles":sources.file_paths,"includeDirs":sources.include_dirs,"fileCount":sources.files.len(),
            "services":services,"summary":catalog["summary"]});
        Self { manifest, sources }
    }
    fn files(mut self) -> Result<Files> {
        self.sources.files.insert(
            MANIFEST.to_owned(),
            serde_json::to_string_pretty(&self.manifest)?,
        );
        Ok(self.sources.files)
    }
}

impl Workspace {
    fn project_path(&self, project: &str) -> PathBuf {
        let key = hex::encode(Sha256::digest(project.as_bytes()));
        self.root.join("projects").join(format!("{key}.json"))
    }

    fn read_project(&self, project: &str) -> Result<Project> {
        let bytes = fs::read(self.project_path(project)).context("工程不存在或无法读取")?;
        let found: Project = serde_json::from_slice(&bytes)?;
        ensure!(
            found.manifest["name"] == project && found.manifest["version"] == MANIFEST_VERSION,
            "工程清单无效"
        );
        Ok(found)
    }

    fn store_project(&self, project: &Project, registry: &Registry) -> Result<()> {
        let key = project.manifest["name"].as_str().context("缺少工程名")?;
        let path = self.project_path(key);
        ensure!(!path.try_exists()?, "工程名已存在，请换一个名称");
        write(&path, &serde_json::to_vec(&project)?)?;
        let _ = project.sources.cache(&path.with_extension("bin"), registry);
        Ok(())
    }

    pub(super) fn save_project(&self, raw: &str) -> Result<Value> {
        let project_name = name(raw)?;
        let current = self.registry()?;
        let sources = &self.saved.sources;
        let prefix = if sources.files.keys().all(|k| k.starts_with("protos/")) {
            ""
        } else {
            "protos/"
        };
        let to_project = |path: &String| format!("{prefix}{path}");
        let mut files: Files = sources
            .files
            .iter()
            .map(|(key, src)| (to_project(key), src.clone()))
            .collect();
        for file in current.catalog()["files"].as_array().into_iter().flatten() {
            let Some(key) = file["path"].as_str() else {
                continue;
            };
            if file["builtin"] == true {
                if let Some(src) = crate::registry::builtin_source(key) {
                    files
                        .entry(format!("{PROTO_DIR}/{key}"))
                        .or_insert_with(|| src.into());
                }
            }
        }
        let mut include_dirs: Vec<_> = sources.include_dirs.iter().map(to_project).collect();
        if !include_dirs.iter().any(|d| d == PROTO_DIR) {
            include_dirs.push(PROTO_DIR.into());
        }
        let bundle = Sources {
            files,
            include_dirs,
            file_paths: sources.file_paths.iter().map(to_project).collect(),
        };
        let registry = bundle.build()?;
        let project = Project::build(&project_name, bundle, &registry);
        self.store_project(&project, &registry)?;
        Ok(json!({"project":project.record(),"manifest":project.manifest}))
    }

    pub(super) fn list_projects(&self) -> Result<Value> {
        let mut projects = Vec::new();
        let root = self.root.join("projects");
        if root.try_exists()? {
            for entry in fs::read_dir(root)? {
                let entry = entry?;
                if !entry.file_type()?.is_file()
                    || entry.path().extension().is_none_or(|ext| ext != "json")
                {
                    continue;
                }
                if let Ok(p) = serde_json::from_reader::<_, Project>(fs::File::open(entry.path())?)
                {
                    projects.push(p.record());
                }
            }
        }
        projects.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
        Ok(json!({"rootDir":"projects","projects":projects}))
    }

    pub(super) fn import_project(&mut self, mut data: Value) -> Result<Value> {
        let external = data["files"].is_object();
        let (project, registry, hit) = if external {
            let mut files = data["files"].take();
            let manifest: Value =
                serde_json::from_str(files[MANIFEST].as_str().context("工程清单不存在")?)?;
            ensure!(
                manifest["version"] == MANIFEST_VERSION,
                "工程清单版本不支持"
            );
            let key = name(manifest["name"].as_str().unwrap_or_default())?;
            files
                .as_object_mut()
                .unwrap()
                .retain(|path, _| path.to_ascii_lowercase().ends_with(".proto"));
            let sources = Sources {
                files: uploads(files)?,
                file_paths: paths(&manifest["requestedFiles"], false)?,
                include_dirs: paths(&manifest["includeDirs"], true)?,
            };
            let registry = sources.build()?;
            let project = Project::build(&key, sources, &registry);
            self.store_project(&project, &registry)?;
            (project, registry, false)
        } else {
            let key = name(data["name"].as_str().unwrap_or_default())?;
            let project = self.read_project(&key)?;
            let cache = self.project_path(&key).with_extension("bin");
            if let Some(registry) = project.sources.restore(&cache) {
                (project, registry, true)
            } else {
                let registry = project.sources.build()?;
                let _ = project.sources.cache(&cache, &registry);
                (project, registry, false)
            }
        };
        let record = project.record();
        let status = self.publish(project.sources, Some(registry), hit)?;
        Ok(
            json!({"project":record,"filePaths":status["filePaths"],"includeDirs":status["includeDirs"],"revision":status["revision"],"status":status}),
        )
    }

    pub(super) fn export_project(&self, raw: &str, archive: bool) -> Result<Value> {
        let key = name(raw)?;
        let files = self.read_project(&key)?.files()?;
        if !archive {
            return Ok(json!({"name":key,"files":files}));
        }
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (path, source) in files {
            zip.start_file(format!("{key}/{}", virtual_path(&path)?), options)?;
            zip.write_all(source.as_bytes())?;
        }
        Ok(json!({"name":key,"base64":STANDARD.encode(zip.finish()?.into_inner())}))
    }

    pub(super) fn remove_project(&self, raw: &str) -> Result<Value> {
        let key = name(raw)?;
        self.read_project(&key)?;
        let path = self.project_path(&key);
        remove(&path.with_extension("bin"))?;
        remove(&path)?;
        Ok(json!({"name":key}))
    }
}

/// A native folder grant authorizes one new directory. Stage the complete
/// export privately so invalid input and duplicate paths leave no partial files.
pub fn export_directory(parent: &Path, data: Value) -> Result<Value> {
    let key = name(data["name"].as_str().context("缺少工程名")?)?;
    let dest = parent.join(&key);
    ensure!(!dest.try_exists()?, "目标目录已存在，请选择其他目录");
    let temp = tempfile::tempdir_in(parent)?;
    for (file, source) in data["files"].as_object().context("无效的工程文件")? {
        let path = virtual_path(file)?;
        ensure!(
            path == MANIFEST || path.to_ascii_lowercase().ends_with(".proto"),
            "无效的工程文件类型"
        );
        let path = temp.path().join(path);
        fs::create_dir_all(path.parent().context("无效目录")?)?;
        fs::File::create_new(path)?
            .write_all(source.as_str().context("无效的文件内容")?.as_bytes())?;
    }
    fs::rename(temp.path(), &dest)?;
    Ok(json!({"canceled":false,"name":key,"directory":dest,"dir":dest}))
}
