# 配套 64Gram 源码

`checkin-bridge.patch` 保存本项目配套客户端相对 64Gram `v1.2.13` 的完整改动，包含新增的桥接源文件和依赖配置。`source.json` 记录上游地址、基础提交、补丁 SHA256 和全部修改文件。主程序源码位于仓库根目录的 `src/`。

在新的源码目录恢复客户端：

```powershell
git clone https://github.com/TDesktop-x64/tdesktop.git 64gram
git -C 64gram checkout --detach 0cf2411c664d14e67a2b8efbb092969162552aaf
git -C 64gram apply --check ../patches/64gram/checkin-bridge.patch
git -C 64gram apply ../patches/64gram/checkin-bridge.patch
git -C 64gram submodule update --init --recursive
```

客户端保留上游 LICENSE 和 LEGAL。补丁应用后，按上游 Windows 构建流程准备依赖，并参照 `docs/64gram-bridge-build.md` 配置本项目客户端。文档中 `build-tmp/` 下的驱动是原开发机器的本地脚本，未作为通用构建入口分发；依赖和预编译库也不包含在本仓库。

在已有开发目录更新补丁：

```powershell
python scripts/export-64gram-patch.py
```

导出使用临时 Git 索引，不改变 `64gram/` 的暂存区或提交历史。
