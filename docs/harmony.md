# 鸿蒙版：自己用电脑构建安装

P2PCLI 的鸿蒙原生版（HarmonyOS 5.0 及以上，也就是“纯血鸿蒙”）暂时没有上架华为应用市场，需要在自己的电脑上从源码构建，再用数据线装到手机上。

鸿蒙 4 及更早的机型还能装安卓应用，直接下载安卓版的 APK 就行，不用看这一篇。

## 准备

- 一台 **Windows** 电脑（构建脚本是 PowerShell 写的）。
- [DevEco Studio](https://developer.huawei.com/consumer/cn/deveco-studio/)：华为官方的鸿蒙开发工具，装的时候自带鸿蒙 SDK。
- 一个华为账号：给自己的手机签名要用。
- [Rust](https://rustup.rs/)，装好后加上鸿蒙的编译目标：

  ```powershell
  rustup target add aarch64-unknown-linux-ohos
  ```

- 一根能传数据的 USB 线。

## 构建

1. 把代码下载到**纯英文的路径**下（鸿蒙的打包工具不认带中文的路径），比如 `D:\code\P2PCLI`：

   ```powershell
   git clone https://github.com/ILoveBingLu/P2PCLI.git D:\code\P2PCLI
   ```

2. 编 Rust 部分（同时会同步界面翻译和版本号）：

   ```powershell
   cd D:\code\P2PCLI
   powershell -ExecutionPolicy Bypass -File mobile\harmony\build-rust.ps1 -Target device
   ```

   第一次编要十几分钟。脚本会按 DevEco Studio 的安装位置找鸿蒙 SDK；装在别处时，把环境变量 `OHOS_NDK_HOME` 设成 SDK 里的 `openharmony` 目录。

3. 用 DevEco Studio 打开 `mobile\harmony` 这个文件夹，等它同步完依赖。

## 签名并装到手机

1. 手机上打开开发者模式：**设置 → 关于本机**，连续点“软件版本”七次；再到 **设置 → 系统 → 开发者选项** 里打开“USB 调试”。
2. 用数据线连上电脑，手机上弹出的“允许调试”点允许。
3. DevEco Studio 里：**File → Project Structure → Signing Configs**，勾选“Automatically generate signature”，按提示登录华为账号。它会给你这台手机生成一份调试签名。
4. 顶部的设备列表选中你的手机，点运行（绿色三角）。装好后手机桌面上就有 P2PCLI 了。

## 以后更新

拉取最新代码（`git pull`）后，重新跑一遍第 2 步的 `build-rust.ps1`，再在 DevEco Studio 里点运行，就会覆盖安装新版本，原来的设置和连过的设备都还在。

调试签名有有效期，过期后应用会打不开：在 DevEco Studio 里重新生成签名、再运行一次就好。
