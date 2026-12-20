//! Offline native build. Only verified source archives are extracted, and all
//! generated files (including libyang's patched parser) live under OUT_DIR.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const LIBYANG_SHA: &str = "08ea468f57f86c26920a76f7d8210809e428be791b05e7b67b8d60f2ba0bdf9f";
const PCRE_SHA: &str = "adeff182406731fd92364386a20063ddfb7a1011b9ebec134e0ffbdcca219e5e";
const DIRENT_SHA: &str = "a91662ee5243d2dae5aee7ed8527f95097afda517cc5cc7ca2699648a74a419c";
const PTHREAD_SHA: &str = "b81136effb7185c77601fe2e0e6ac19bd996912e4814cebdd3010b0fac9e259b";
const IANA_MANIFEST_SHA: &str = "0d3d70d0c54ee7f6f1ff853ccb484ceaee252d9ef8380ee3317059d713449d53";

fn cmake() -> Command {
    Command::new(env::var_os("CMAKE").unwrap_or_else(|| "cmake".into()))
}

fn run(cmd: &mut Command) {
    assert!(
        cmd.status()
            .unwrap_or_else(|e| panic!("Unable to run {cmd:?}: {e}"))
            .success(),
        "{cmd:?} failed"
    );
}

fn verify(path: &Path, digest: &str) {
    assert!(
        fs::symlink_metadata(path).unwrap().is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(fs::read(path).unwrap())),
        digest,
        "Wrong SHA256 for {}",
        path.display()
    );
}

fn unpack(src: &Path, name: &str, archive: &str, digest: &str, root: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("vendor")
        .join(archive);
    verify(&path, digest);
    let destination = src.join(name);
    let partial = src.join(format!("{name}-extract"));
    if partial.exists() {
        fs::remove_dir_all(&partial).unwrap();
    }
    fs::create_dir_all(&partial).unwrap();
    run(cmake()
        .current_dir(&partial)
        .args(["-E", "tar", "xf"])
        .arg(path));
    let directory = partial.join(root);
    assert!(directory.is_dir(), "Unexpected source archive {archive}");
    if destination.exists() {
        fs::remove_dir_all(&destination).unwrap();
    }
    fs::rename(directory, destination).unwrap();
    fs::remove_dir(partial).unwrap();
}

fn patch(path: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    assert_eq!(
        text.matches(from).count(),
        1,
        "Pinned source changed in {}",
        path.display()
    );
    fs::write(path, text.replace(from, to)).unwrap();
}

fn include_model(notices: &mut String, path: &Path) {
    let module = fs::read_to_string(path).unwrap();
    notices.push_str(&format!(
        "\n--- {} ---\n",
        path.file_name().unwrap().to_string_lossy()
    ));
    // Keep each module's preamble including the complete RFC copyright notice.
    for line in module
        .lines()
        .take_while(|line| !line.trim_start().starts_with("revision "))
    {
        notices.push_str(line);
        notices.push('\n');
    }
}

fn embed_modules(out: &Path, src: &Path, windows: bool) {
    let mut notices = String::new();
    let mut licenses = vec![("libyang", "yang/LICENSE"), ("PCRE2", "pcre/LICENCE.md")];
    if windows {
        licenses.extend([
            ("dirent", "dirent/LICENSE"),
            ("PThreads4W", "pthreads/LICENSE"),
            ("PThreads4W notices", "pthreads/NOTICE"),
            ("PThreads4W contributors", "pthreads/CONTRIBUTORS"),
        ]);
    }
    for (name, path) in licenses {
        notices.push_str(&format!(
            "--- {name} ---\n{}\n",
            fs::read_to_string(src.join(path)).unwrap()
        ));
    }

    let iana = Path::new("../../../resources/libyang/iana");
    verify(&iana.join("manifest.json"), IANA_MANIFEST_SHA);
    let manifest: Value =
        serde_json::from_slice(&fs::read(iana.join("manifest.json")).unwrap()).unwrap();
    let entries = manifest["modules"].as_array().unwrap();
    assert_eq!(
        fs::read_dir(iana)
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "yang"))
            .count(),
        entries.len(),
        "Unexpected IANA module set"
    );
    let mut source = String::from("const BUILTINS: &[(&str, &[u8], bool)] = &[\n");
    let mut modules: Vec<_> = fs::read_dir(src.join("yang/modules"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    modules.sort();
    for path in modules {
        if path.extension().is_some_and(|ext| ext == "yang") {
            include_model(&mut notices, &path);
            source.push_str(&format!(
                "({:?}, include_bytes!({:?}), true),\n",
                path.file_name().unwrap(),
                path
            ));
        }
    }
    for item in entries {
        let file = item["file"].as_str().unwrap();
        let path = iana.join(file);
        verify(&path, item["sha256"].as_str().unwrap());
        let path = path.canonicalize().unwrap();
        include_model(&mut notices, &path);
        source.push_str(&format!("({file:?}, include_bytes!({path:?}), false),\n"));
    }
    source.push_str("];\n");
    fs::write(out.join("modules.rs"), source).unwrap();
    fs::write(out.join("notices.txt"), notices).unwrap();
}

fn main() {
    for key in [
        "CMAKE",
        "CMAKE_GENERATOR",
        "CMAKE_GENERATOR_PLATFORM",
        "CMAKE_GENERATOR_TOOLSET",
        "CMAKE_TOOLCHAIN_FILE",
        "CC",
        "CFLAGS",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    for input in [
        "vendor",
        "src/native.c",
        "CMakeLists.txt",
        "../../../scripts/netnexus-libyang-schema.c",
        "../../../scripts/libyang-metadata-parser.c",
        "../../../resources/libyang/manifest.json",
        "../../../resources/libyang/iana",
    ] {
        println!("cargo:rerun-if-changed={input}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let src = out.join("src");
    let build = out.join("build");
    // Archives preserve upstream timestamps. A new pin may otherwise reuse
    // newer object files or a CMake cache from the previous toolchain.
    if build.exists() {
        fs::remove_dir_all(&build).unwrap();
    }
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let release: Value =
        serde_json::from_slice(&fs::read("../../../resources/libyang/manifest.json").unwrap())
            .unwrap();
    for (name, prefix, digest) in [
        ("yang", "libyang", LIBYANG_SHA),
        ("pcre", "pcre2", PCRE_SHA),
    ] {
        let version = release[format!("{prefix}Version")].as_str().unwrap();
        let commit = release[format!("{prefix}Commit")].as_str().unwrap();
        unpack(
            &src,
            name,
            &format!("{prefix}-{version}.tar.gz"),
            digest,
            &format!("{prefix}-{commit}"),
        );
    }
    // Match the metadata adapter in scripts/prepare-libyang-metadata.js.
    let parser = src.join("yang/src/parser_yang.c");
    let marker = "    if (ly_strncmp(PARSER_CUR_PMOD(ctx)->mod->name, word, word_len)) {";
    patch(
        &parser,
        marker,
        &format!(
            r#"    if (!PARSER_CUR_PMOD(ctx)->mod->name) {{
        ret = lysdict_insert(PARSER_CTX(ctx), word, word_len, &submod->mod->name);
        if (ret) {{ free(buf); return ret; }}
    }}
{marker}"#
        ),
    );
    use std::io::Write;
    let mut file = fs::OpenOptions::new().append(true).open(parser).unwrap();
    writeln!(
        file,
        "\n{}",
        include_str!("../../../scripts/libyang-metadata-parser.c")
    )
    .unwrap();
    drop(file);
    let mut configure = cmake();
    configure
        .args(["-S", ".", "-B"])
        .arg(&build)
        .arg(format!("-DSRC:PATH={}", src.display()))
        .arg("-DCMAKE_BUILD_TYPE=Release");
    if let Some(toolchain) = env::var_os("CMAKE_TOOLCHAIN_FILE") {
        configure.arg(format!(
            "-DCMAKE_TOOLCHAIN_FILE:FILEPATH={}",
            PathBuf::from(toolchain).display()
        ));
    }
    if os == "windows" {
        let dirent = release["windowsDependencies"]["dirent"]["version"]
            .as_str()
            .unwrap();
        let threads = release["windowsDependencies"]["pthreads"]["version"]
            .as_str()
            .unwrap()
            .split('#')
            .next()
            .unwrap();
        unpack(
            &src,
            "dirent",
            &format!("dirent-{dirent}.tar.gz"),
            DIRENT_SHA,
            &format!("dirent-{dirent}"),
        );
        unpack(
            &src,
            "pthreads",
            &format!("pthreads4w-{threads}.zip"),
            PTHREAD_SHA,
            "pthreads4w-code-07053a521b0a9deb6db2a649cde1f828f2eb1f4f",
        );
        if env::var("CARGO_CFG_TARGET_FEATURE")
            .unwrap_or_default()
            .split(',')
            .any(|feature| feature == "crt-static")
        {
            configure.arg("-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded");
        }

        patch(
            &src.join("yang/CMakeLists.txt"),
            "    find_package(pthreads REQUIRED)",
            "    # Parent supplies PThreads4W.",
        );
        let decl = "#      define LIBYANG_API_DECL __declspec(dllimport)\n#    endif";
        patch(&src.join("yang/src/ly_config.h.in"),
            &format!("{decl}\n#  endif"),
            &format!("{decl}\n#  else\n#    define LIBYANG_API_DEF\n#    define LIBYANG_API_DECL\n#  endif"));
    } else if os == "macos" {
        let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        let arch = if arch == "aarch64" { "arm64" } else { &arch };
        configure.arg(format!("-DCMAKE_OSX_ARCHITECTURES={arch}"));
    }
    embed_modules(&out, &src, os == "windows");
    run(&mut configure);
    run(cmake()
        .arg("--build")
        .arg(&build)
        .args(["--config", "Release", "--target", "nn_export", "--parallel"])
        .arg(env::var("NUM_JOBS").unwrap()));
    println!(
        "cargo:rustc-link-search=native={}",
        build.join("archive").display()
    );
    for name in ["nn_export", "nn_yang", "nn_pcre2"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    if os == "windows" {
        println!("cargo:rustc-link-lib=static=nn_pthreads");
        println!("cargo:rustc-link-lib=shlwapi");
        println!("cargo:rustc-link-lib=ws2_32");
    } else {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
        if os == "linux" {
            println!("cargo:rustc-link-lib=dl");
        }
    }
}
