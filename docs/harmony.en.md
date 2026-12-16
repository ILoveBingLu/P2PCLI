# HarmonyOS: build and install it yourself

The native HarmonyOS version of P2PCLI (HarmonyOS 5.0 and later, a.k.a. HarmonyOS NEXT) isn't on Huawei AppGallery yet. Build it from source on your own computer and install it to your phone over USB.

Phones on HarmonyOS 4 or earlier can still install Android apps — just download the Android APK instead.

## What you need

- A **Windows** PC (the build scripts are PowerShell).
- [DevEco Studio](https://developer.huawei.com/consumer/en/deveco-studio/), Huawei's HarmonyOS IDE; it installs the HarmonyOS SDK.
- A Huawei account, used to sign the app for your own phone.
- [Rust](https://rustup.rs/), with the HarmonyOS target:

  ```powershell
  rustup target add aarch64-unknown-linux-ohos
  ```

- A USB data cable.

## Build

1. Clone the code into a path with **only English characters** (the HarmonyOS packager rejects non-ASCII paths), e.g. `D:\code\P2PCLI`:

   ```powershell
   git clone https://github.com/ILoveBingLu/P2PCLI.git D:\code\P2PCLI
   ```

2. Build the Rust part (this also syncs UI translations and the version number):

   ```powershell
   cd D:\code\P2PCLI
   powershell -ExecutionPolicy Bypass -File mobile\harmony\build-rust.ps1 -Target device
   ```

   The first build takes over ten minutes. The script looks for the HarmonyOS SDK where DevEco Studio installed it; if it's elsewhere, set `OHOS_NDK_HOME` to the SDK's `openharmony` folder.

3. Open the `mobile\harmony` folder in DevEco Studio and let it sync.

## Sign and install

1. On the phone, enable developer mode: **Settings → About phone**, tap "Software version" seven times; then in **Settings → System → Developer options** turn on "USB debugging".
2. Connect the phone with the cable and allow debugging when asked.
3. In DevEco Studio: **File → Project Structure → Signing Configs**, check "Automatically generate signature" and sign in with your Huawei account. It creates a debug signature for your phone.
4. Pick your phone in the device list at the top and click Run (green triangle). P2PCLI appears on the home screen.

## Updating

After `git pull`, run `build-rust.ps1` from step 2 again, then click Run in DevEco Studio. It installs over the old version and keeps your settings and devices.

Debug signatures expire; if the app stops opening, regenerate the signature in DevEco Studio and run again.
