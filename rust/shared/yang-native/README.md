# 静态 libyang

桌面版和无界面服务通过本包调用 libyang。两个入口都静态链接 libyang、PCRE2 和
[NetNexus 模型导出器](../../../scripts/netnexus-libyang-schema.c)。该导出器和
[元数据解析器](../../../scripts/libyang-metadata-parser.c) 也供 Electron 命令行工具使用。
Rust 运行时无需安装 Node、`yanglint`、libyang 动态库或额外的模型目录。

## 编译与检查

需要 Rust stable、C11 编译器和 CMake。Linux 和 macOS 使用 CMake 3.16 及以上版本，
Windows 使用 Visual Studio 2022 的 C++ 生成工具、Windows SDK 和 CMake 3.22 及以上版本。
可用 `CMAKE` 指定 CMake 程序，用 `CMAKE_TOOLCHAIN_FILE` 指定工具链文件。
在 Debian 构建容器里可安装 `build-essential cmake pkg-config`。编译时保留仓库内的
`scripts/`、`resources/libyang/` 及 `rust/` 的相对位置。

Cargo 依赖已缓存后，在仓库根目录可以离线运行以下检查。

```sh
cd rust
cargo test -p netnexus-yang-native --locked --offline
cargo clippy -p netnexus-yang-native --all-targets --locked --offline -- -D warnings
```

原生构建只在 Cargo 的 `OUT_DIR` 解压、修补和编译源码。运行时每次调用使用独立上下文和临时目录，
因此服务账户需要可写的临时目录。元数据解析只加载 libyang 初始化所需的模块。编译和实例校验还会
加载可用的 IANA 模块。调用方应将所选工作区模块按 `名称@修订日期.yang` 或 `名称.yang` 平铺到搜索目录，
以便在解析未指定修订日期的导入时排除同名 IANA 模块。调用方须使用阻塞工作线程执行这些同步操作。

## 源码与许可

`vendor/` 保存上游源码归档。版本对应 [Electron 固定版本清单](../../../resources/libyang/manifest.json)。

| 依赖 | 归档来源 | 使用范围 |
| --- | --- | --- |
| libyang 5.8.6 | [CESNET/libyang 固定提交](https://github.com/CESNET/libyang/tree/47351e59e2965e350f9d4098f15ecbe6b3850f6f) | 全平台 |
| PCRE2 10.47 | [PCRE2Project/pcre2 固定提交](https://github.com/PCRE2Project/pcre2/tree/f454e231fe5006dd7ff8f4693fd2b8eb94333429) | 全平台 |
| dirent 1.26 | [tronkko/dirent 1.26](https://github.com/tronkko/dirent/tree/1.26) | Windows |
| PThreads4W 3.0.0 | [SourceForge 固定提交](https://sourceforge.net/p/pthreads4w/code/ci/07053a521b0a9deb6db2a649cde1f828f2eb1f4f/tree/) | Windows |

[构建脚本](build.rs) 校验目标平台所需归档、[IANA 清单](../../../resources/libyang/iana/manifest.json)
以及每个模块的 SHA-256。升级依赖时同步更新归档、清单和构建脚本中的校验值，并复核元数据解析和
Windows 静态链接补丁。变更共享 C 源码后需重新构建对应平台的 Electron 工具并运行
`npm run libyang:verify`、`npm run libyang:smoke`。

`notices()` 返回随当前目标编译的第三方许可、版权声明和模块说明，可通过
`GET /api/v2/yang/licenses` 读取。Windows 版本还包含 PThreads4W 的 NOTICE 和贡献者名单。
