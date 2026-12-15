; Tauri 的安装脚本在插入界面页面之前引入这个文件，这里放界面上的调整。
; 图片由 scripts/render-art.mjs 从同目录的 SVG 生成。

; 每页顶栏的图标放在右边，标题和说明留在左边
!define MUI_HEADERIMAGE_RIGHT

!define /ifndef ERROR_MORE_DATA 234
!define /ifndef RmRebootReasonPermissionDenied 1

Var P2PCLI_RmSession
Var P2PCLI_RmErr
Var P2PCLI_RmCount
Var P2PCLI_RmReasons
Var P2PCLI_RmBuf
Var P2PCLI_RmIdx
Var P2PCLI_RmOffset
Var P2PCLI_RmEntry
Var P2PCLI_RmPtr
Var P2PCLI_RmPid
Var P2PCLI_RmType
Var P2PCLI_Matched
Var P2PCLI_KilledAny
Var P2PCLI_ElevKillArgs
Var P2PCLI_PollIdx
Var P2PCLI_Flag
Var P2PCLI_IsAdmin
Var P2PCLI_NormPath

; 兼容 @tauri-apps/cli 2.12.6（不含 WriteErrorToConsole 宏）：静默模式下将错误输出到附着的控制台。
!macro P2PCLI_WRITE_CONSOLE_ERR msg
  System::Call 'kernel32::AttachConsole(i -1) i .r0'
  ${If} $0 <> 0
    System::Call 'kernel32::GetStdHandle(i -11) p .r0'
    ${If} $0 P<> 0
    ${AndIf} $0 P<> -1
      System::Call 'kernel32::SetConsoleTextAttribute(p r0, i 0x0004)'
      FileWrite $0 "${msg}"
    ${EndIf}
  ${EndIf}
!macroend

; 探测指定可执行文件路径当前是否被 Windows Restart Manager 检测到占用。
; 输出：$P2PCLI_RmErr（234 表示仍有进程占用）、$P2PCLI_RmCount、$P2PCLI_RmReasons。
!macro P2PCLI_PROBE_RM targetPath
  StrCpy $P2PCLI_RmErr 0
  StrCpy $P2PCLI_RmCount 0
  StrCpy $P2PCLI_RmReasons 0
  !insertmacro RestartManager_StartSession $P2PCLI_RmSession
  ${If} $P2PCLI_RmSession != ""
    !insertmacro RestartManager_RegisterFile $P2PCLI_RmSession "${targetPath}"
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(i $P2PCLI_RmSession, *i .r1, *i 0 r2, p 0, *i .r3) i .r0'
      StrCpy $P2PCLI_RmErr $0
      StrCpy $P2PCLI_RmCount $1
      StrCpy $P2PCLI_RmReasons $3
    ${EndIf}
    !insertmacro RestartManager_EndSession $P2PCLI_RmSession
    StrCpy $P2PCLI_RmSession ""
  ${EndIf}
!macroend

; 仅按安装目录精确路径（`QueryFullProcessImageNameW`）定位并结束占用目标文件的进程，
; 避免跨通道（正式版 P2PCLI 与 P2PCLI Canary 同名可执行文件）误杀；
; 若进程因权限不足无法以当前令牌结束，则记录精确 PID 供后续定向提权结束。
!macro P2PCLI_KILL_BY_RM_PATH targetPath expectedAppName
  !define P2PCLI_KILL_UID ${__COUNTER__}
  StrCpy $P2PCLI_ElevKillArgs ""
  StrCpy $P2PCLI_KilledAny 0
  ; 规范化目标路径（消除 8.3 短路径与多余分隔符），确保与 QueryFullProcessImageNameW 返回的长路径精确匹配。
  StrCpy $P2PCLI_NormPath "${targetPath}"
  StrCpy $4 ""
  System::Call 'kernel32::GetFullPathNameW(w "${targetPath}", i ${NSIS_MAX_STRLEN}, w .r4, p 0) i .r0'
  ${If} $0 > 0
  ${AndIf} $0 < ${NSIS_MAX_STRLEN}
    StrCpy $P2PCLI_NormPath $4
  ${EndIf}
  StrCpy $4 ""
  System::Call 'kernel32::GetLongPathNameW(w "$P2PCLI_NormPath", w .r4, i ${NSIS_MAX_STRLEN}) i .r0'
  ${If} $0 > 0
  ${AndIf} $0 < ${NSIS_MAX_STRLEN}
    StrCpy $P2PCLI_NormPath $4
  ${EndIf}
  !insertmacro RestartManager_StartSession $P2PCLI_RmSession
  ${If} $P2PCLI_RmSession != ""
    !insertmacro RestartManager_RegisterFile $P2PCLI_RmSession "$P2PCLI_NormPath"
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(i $P2PCLI_RmSession, *i .r1, *i 0 r2, p 0, *i .r3) i .r0'
      ${If} $0 = ${ERROR_MORE_DATA}
      ${AndIf} $1 > 0
        StrCpy $P2PCLI_RmCount $1
        IntOp $4 $P2PCLI_RmCount * 668
        System::Alloc $4
        Pop $P2PCLI_RmBuf
        ${If} $P2PCLI_RmBuf P<> 0
          StrCpy $2 $P2PCLI_RmCount
          System::Call 'RSTRTMGR::RmGetList(i $P2PCLI_RmSession, *i .r1, *i r2 r2, p $P2PCLI_RmBuf, *i .r3) i .r0'
          ${If} $0 = 0
          ${OrIf} $0 = ${ERROR_MORE_DATA}
            ${If} $2 > 0
              StrCpy $P2PCLI_RmCount $2
              StrCpy $P2PCLI_RmIdx 0
              p2pcli_rm_loop_${P2PCLI_KILL_UID}:
                IntCmp $P2PCLI_RmIdx $P2PCLI_RmCount p2pcli_rm_done_${P2PCLI_KILL_UID} 0 p2pcli_rm_done_${P2PCLI_KILL_UID}
                IntOp $P2PCLI_RmOffset $P2PCLI_RmIdx * 668
                System::Int64Op $P2PCLI_RmBuf + $P2PCLI_RmOffset
                Pop $P2PCLI_RmEntry
                System::Call '*$P2PCLI_RmEntry(i .r7)'
                StrCpy $P2PCLI_RmPid $7
                System::Int64Op $P2PCLI_RmEntry + 652
                Pop $P2PCLI_RmPtr
                System::Call '*$P2PCLI_RmPtr(i .r8)'
                StrCpy $P2PCLI_RmType $8
                StrCpy $P2PCLI_Matched 0
                ${If} $P2PCLI_RmPid > 0
                  System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i $P2PCLI_RmPid) p .r9'
                  ${If} $9 P<> 0
                    StrCpy $6 ""
                    System::Call 'kernel32::QueryFullProcessImageNameW(p r9, i 0, w .r6, *i ${NSIS_MAX_STRLEN} r5) i .r0'
                    System::Call 'kernel32::CloseHandle(p r9)'
                    ${If} $0 <> 0
                    ${AndIf} $6 == "$P2PCLI_NormPath"
                      StrCpy $P2PCLI_Matched 1
                    ${EndIf}
                  ${ElseIf} "${expectedAppName}" != ""
                    ; OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION) 失败时仅允许匹配普通应用进程类型 (0..2)，
                    ; 绝不误杀 RmService(3) / RmExplorer(4) / RmConsole(5) / RmCritical(1000)。
                    ; Restart Manager 已按精确文件路径注册，因此 strAppName 兜底同样严格隔离跨通道。
                    ${If} $P2PCLI_RmType >= 0
                    ${AndIf} $P2PCLI_RmType <= 2
                      System::Int64Op $P2PCLI_RmEntry + 12
                      Pop $P2PCLI_RmPtr
                      StrCpy $6 ""
                      System::Call '*$P2PCLI_RmPtr(&w256 .r6)'
                      ${If} $6 == "${expectedAppName}"
                      ${OrIf} $6 == "${MAINBINARYNAME}"
                      ${OrIf} $6 == "${MAINBINARYNAME}.exe"
                        StrCpy $P2PCLI_Matched 1
                      ${EndIf}
                    ${EndIf}
                  ${EndIf}
                  ${If} $P2PCLI_Matched = 1
                    System::Call 'kernel32::OpenProcess(i 0x0001, i 0, i $P2PCLI_RmPid) p .r9'
                    ${If} $9 P<> 0
                      System::Call 'kernel32::TerminateProcess(p r9, i 0) i .r0'
                      System::Call 'kernel32::CloseHandle(p r9)'
                      ${If} $0 <> 0
                        StrCpy $P2PCLI_KilledAny 1
                      ${Else}
                        StrCpy $P2PCLI_ElevKillArgs "$P2PCLI_ElevKillArgs /PID $P2PCLI_RmPid"
                      ${EndIf}
                    ${Else}
                      StrCpy $P2PCLI_ElevKillArgs "$P2PCLI_ElevKillArgs /PID $P2PCLI_RmPid"
                    ${EndIf}
                  ${EndIf}
                ${EndIf}
                IntOp $P2PCLI_RmIdx $P2PCLI_RmIdx + 1
                Goto p2pcli_rm_loop_${P2PCLI_KILL_UID}
              p2pcli_rm_done_${P2PCLI_KILL_UID}:
            ${EndIf}
          ${EndIf}
          System::Free $P2PCLI_RmBuf
          StrCpy $P2PCLI_RmBuf 0
        ${EndIf}
      ${EndIf}
    ${EndIf}
    !insertmacro RestartManager_EndSession $P2PCLI_RmSession
    StrCpy $P2PCLI_RmSession ""
  ${EndIf}
  !undef P2PCLI_KILL_UID
!macroend

; 在重命名 psmux.exe / p2pcli-service.exe 前先确保主程序已干净退出，
; 解决以下三类误报「权限不足，无法关闭」问题：
; 1. 应用内在线更新刚启动安装程序，旧进程仍在收尾退出（竞态）；
; 2. 旧进程以管理员权限运行而 currentUser 安装器为中权限（先发免 UAC 优雅退出事件，旧版不支持时仅定向提权结束精确 PID）；
; 3. 安全软件裁剪 RmGetList 的 PROCESS_VM_READ 导致误报 RmRebootReasonPermissionDenied。
; 任何中止路径都在修改目录内任何文件之前退出，绝不留下 .old 半残状态。
!macro P2PCLI_PREPARE_APP_CLOSE
  !define P2PCLI_APP_UID ${__COUNTER__}
  IfFileExists "$INSTDIR\${MAINBINARYNAME}.exe" 0 p2pcli_app_ready_${P2PCLI_APP_UID}
    !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
    ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
      Goto p2pcli_app_ready_${P2PCLI_APP_UID}
    ${EndIf}

    ; 自动/静默/更新模式下先等待正在退出的旧进程收尾（最多 6 秒）
    ${If} ${Silent}
    ${OrIf} $PassiveMode = 1
    ${OrIf} $UpdateMode = 1
      StrCpy $P2PCLI_PollIdx 0
      p2pcli_wait_inflight_${P2PCLI_APP_UID}:
        IntCmp $P2PCLI_PollIdx 24 p2pcli_wait_inflight_done_${P2PCLI_APP_UID} 0 p2pcli_wait_inflight_done_${P2PCLI_APP_UID}
        Sleep 250
        !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
        ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
          Goto p2pcli_app_ready_${P2PCLI_APP_UID}
        ${EndIf}
        IntOp $P2PCLI_PollIdx $P2PCLI_PollIdx + 1
        Goto p2pcli_wait_inflight_${P2PCLI_APP_UID}
      p2pcli_wait_inflight_done_${P2PCLI_APP_UID}:
    ${Else}
      ; 交互式安装/卸载：先向用户确认再关闭主程序，取消则不改动任何文件
      IntOp $P2PCLI_Flag $P2PCLI_RmReasons & ${RmRebootReasonPermissionDenied}
      ${If} $P2PCLI_Flag <> 0
        MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "${PRODUCTNAME} 正在运行（可能需要管理员权限才能关闭）。$\n点击“确定”尝试关闭并继续，或点击“取消”退出。" IDOK p2pcli_confirm_ok_${P2PCLI_APP_UID} IDCANCEL p2pcli_confirm_cancel_${P2PCLI_APP_UID}
      ${Else}
        MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "${PRODUCTNAME} 正在运行！$\n点击“确定”以终止运行并继续。" IDOK p2pcli_confirm_ok_${P2PCLI_APP_UID} IDCANCEL p2pcli_confirm_cancel_${P2PCLI_APP_UID}
      ${EndIf}
      p2pcli_confirm_cancel_${P2PCLI_APP_UID}:
        Abort "${PRODUCTNAME} 正在运行！请关闭后再试。"
      p2pcli_confirm_ok_${P2PCLI_APP_UID}:
    ${EndIf}

    ; 免 UAC 跨权限优雅退出信号（新版本监听 Local\P2PCLI-UpdateExit-${BUNDLEID}）
    System::Call 'kernel32::OpenEventW(i 0x0002, i 0, w "Local\P2PCLI-UpdateExit-${BUNDLEID}") p .r0'
    ${If} $0 P<> 0
      DetailPrint "正在请求 ${PRODUCTNAME} 优雅退出..."
      System::Call 'kernel32::SetEvent(p r0)'
      System::Call 'kernel32::CloseHandle(p r0)'
      StrCpy $P2PCLI_PollIdx 0
      p2pcli_wait_graceful_${P2PCLI_APP_UID}:
        IntCmp $P2PCLI_PollIdx 24 p2pcli_wait_graceful_done_${P2PCLI_APP_UID} 0 p2pcli_wait_graceful_done_${P2PCLI_APP_UID}
        Sleep 250
        !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
        ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
          Goto p2pcli_app_ready_${P2PCLI_APP_UID}
        ${EndIf}
        IntOp $P2PCLI_PollIdx $P2PCLI_PollIdx + 1
        Goto p2pcli_wait_graceful_${P2PCLI_APP_UID}
      p2pcli_wait_graceful_done_${P2PCLI_APP_UID}:
    ${EndIf}

    ; 精确路径非提权关闭（解决安全软件误报 RmRebootReasonPermissionDenied 而无需提权）
    !insertmacro P2PCLI_KILL_BY_RM_PATH "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    ${If} $P2PCLI_KilledAny = 1
      StrCpy $P2PCLI_PollIdx 0
      p2pcli_wait_killed_${P2PCLI_APP_UID}:
        IntCmp $P2PCLI_PollIdx 16 p2pcli_wait_killed_done_${P2PCLI_APP_UID} 0 p2pcli_wait_killed_done_${P2PCLI_APP_UID}
        Sleep 250
        !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
        ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
          Goto p2pcli_app_ready_${P2PCLI_APP_UID}
        ${EndIf}
        IntOp $P2PCLI_PollIdx $P2PCLI_PollIdx + 1
        Goto p2pcli_wait_killed_${P2PCLI_APP_UID}
      p2pcli_wait_killed_done_${P2PCLI_APP_UID}:
    ${Else}
      !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
        Goto p2pcli_app_ready_${P2PCLI_APP_UID}
      ${EndIf}
    ${EndIf}

    ; 定向提权关闭：仅在仍存在无法以普通权限关闭的旧版高权限精确 PID 时请求一次 runas
    ${If} $P2PCLI_ElevKillArgs != ""
      ${If} ${Silent}
        !insertmacro P2PCLI_WRITE_CONSOLE_ERR "权限不足，无法关闭 ${PRODUCTNAME}（高权限进程仍在运行），请关闭后再试。$\n"
        Abort
      ${EndIf}
      System::Call 'shell32::IsUserAnAdmin() i .r0'
      StrCpy $P2PCLI_IsAdmin $0
      ${If} $P2PCLI_IsAdmin = 0
        DetailPrint "检测到 ${PRODUCTNAME} 正在以管理员权限运行，正在请求授权关闭旧进程..."
        ClearErrors
        ExecShellWait "runas" "$SYSDIR\taskkill.exe" "/F$P2PCLI_ElevKillArgs" SW_HIDE
        ${IfNot} ${Errors}
          StrCpy $P2PCLI_PollIdx 0
          p2pcli_wait_elev_${P2PCLI_APP_UID}:
            IntCmp $P2PCLI_PollIdx 24 p2pcli_wait_elev_done_${P2PCLI_APP_UID} 0 p2pcli_wait_elev_done_${P2PCLI_APP_UID}
            Sleep 250
            !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
            ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
              Goto p2pcli_app_ready_${P2PCLI_APP_UID}
            ${EndIf}
            IntOp $P2PCLI_PollIdx $P2PCLI_PollIdx + 1
            Goto p2pcli_wait_elev_${P2PCLI_APP_UID}
          p2pcli_wait_elev_done_${P2PCLI_APP_UID}:
        ${EndIf}
      ${EndIf}
    ${EndIf}

    ; 若仍被占用且不属于权限不足，先在此尝试一次 Restart Manager 强制关闭，避免落到后续模板检查引发二次弹窗或残留 .old 文件
    ${If} $P2PCLI_RmErr = ${ERROR_MORE_DATA}
      IntOp $P2PCLI_Flag $P2PCLI_RmReasons & ${RmRebootReasonPermissionDenied}
      ${If} $P2PCLI_Flag = 0
        !insertmacro RestartManager_StartSession $P2PCLI_RmSession
        ${If} $P2PCLI_RmSession != ""
          !insertmacro RestartManager_RegisterFile $P2PCLI_RmSession "$INSTDIR\${MAINBINARYNAME}.exe"
          ${If} $0 = 0
            System::Call 'RSTRTMGR::RmShutdown(i $P2PCLI_RmSession, i ${RmForceShutdown}, p 0) i .r0'
          ${EndIf}
          !insertmacro RestartManager_EndSession $P2PCLI_RmSession
          StrCpy $P2PCLI_RmSession ""
        ${EndIf}
        !insertmacro P2PCLI_PROBE_RM "$INSTDIR\${MAINBINARYNAME}.exe"
        ${If} $P2PCLI_RmErr <> ${ERROR_MORE_DATA}
          Goto p2pcli_app_ready_${P2PCLI_APP_UID}
        ${EndIf}
      ${EndIf}
    ${EndIf}

    ; 最终兜底拦截：无论权限不足、跨会话占用或其他占用原因，只要主程序仍未释放即在此中止，绝不继续改名旁路文件
    ${If} $P2PCLI_RmErr = ${ERROR_MORE_DATA}
      IntOp $P2PCLI_Flag $P2PCLI_RmReasons & ${RmRebootReasonPermissionDenied}
      ${If} $P2PCLI_Flag <> 0
        ${If} ${Silent}
          !insertmacro P2PCLI_WRITE_CONSOLE_ERR "权限不足，无法关闭 ${PRODUCTNAME}，请关闭后再试。$\n"
          Abort
        ${Else}
          Abort "权限不足，无法关闭 ${PRODUCTNAME}。请先手动关闭 ${PRODUCTNAME} 后再试。"
        ${EndIf}
      ${Else}
        ${If} ${Silent}
          !insertmacro P2PCLI_WRITE_CONSOLE_ERR "无法关闭 ${PRODUCTNAME}（进程仍占用安装目录），请关闭后再试。$\n"
          Abort
        ${Else}
          Abort "无法关闭 ${PRODUCTNAME}。请先手动关闭 ${PRODUCTNAME} 后再试。"
        ${EndIf}
      ${EndIf}
    ${EndIf}
  p2pcli_app_ready_${P2PCLI_APP_UID}:
  !undef P2PCLI_APP_UID
!macroend

; 关掉窗口后 psmux 仍占着安装目录里的 psmux.exe。不先放开这个文件，更新和覆盖安装会停在“无法写入”。
; 通过 Restart Manager 按安装目录精确路径仅结束当前通道的 psmux.exe；结束不掉就把旧文件改名，新文件照样能写进去。
!macro P2PCLI_RELEASE_PSMUX
  !define P2PCLI_PSMUX_UID ${__COUNTER__}
  IfFileExists "$INSTDIR\psmux.exe" 0 p2pcli_psmux_ready_${P2PCLI_PSMUX_UID}
    !insertmacro P2PCLI_KILL_BY_RM_PATH "$INSTDIR\psmux.exe" ""
    ${If} $P2PCLI_KilledAny = 1
      Sleep 500
    ${EndIf}
    Delete "$INSTDIR\psmux.exe.old"
    ClearErrors
    Rename "$INSTDIR\psmux.exe" "$INSTDIR\psmux.exe.old"
  p2pcli_psmux_ready_${P2PCLI_PSMUX_UID}:
  !undef P2PCLI_PSMUX_UID
!macroend

; 若命令行或守护进程正使用当前安装目录的 p2pcli.exe，覆盖升级时仅将旧文件改名，不强杀活跃 CLI/守护进程。
!macro P2PCLI_RELEASE_CLI
  !define P2PCLI_CLI_UID ${__COUNTER__}
  IfFileExists "$INSTDIR\p2pcli.exe" 0 p2pcli_cli_ready_${P2PCLI_CLI_UID}
    Delete "$INSTDIR\p2pcli.exe.old"
    ClearErrors
    Rename "$INSTDIR\p2pcli.exe" "$INSTDIR\p2pcli.exe.old"
  p2pcli_cli_ready_${P2PCLI_CLI_UID}:
  !undef P2PCLI_CLI_UID
!macroend

; 如果用户开启了可选的 Windows 系统服务，安装版覆盖升级时仅将旧 p2pcli-service.exe 改名，
; 不在普通用户安装器里强杀 SYSTEM 服务。
!macro P2PCLI_RELEASE_SERVICE
  !define P2PCLI_SVC_UID ${__COUNTER__}
  IfFileExists "$INSTDIR\p2pcli-service.exe" 0 p2pcli_service_ready_${P2PCLI_SVC_UID}
    Delete "$INSTDIR\p2pcli-service.exe.old"
    ClearErrors
    Rename "$INSTDIR\p2pcli-service.exe" "$INSTDIR\p2pcli-service.exe.old"
  p2pcli_service_ready_${P2PCLI_SVC_UID}:
  !undef P2PCLI_SVC_UID
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro P2PCLI_PREPARE_APP_CLOSE
  !insertmacro P2PCLI_RELEASE_PSMUX
  !insertmacro P2PCLI_RELEASE_CLI
  !insertmacro P2PCLI_RELEASE_SERVICE
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro P2PCLI_PREPARE_APP_CLOSE
  !insertmacro P2PCLI_RELEASE_PSMUX
  !insertmacro P2PCLI_RELEASE_CLI
  !insertmacro P2PCLI_RELEASE_SERVICE
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Delete /REBOOTOK "$INSTDIR\psmux.exe.old"
  Delete /REBOOTOK "$INSTDIR\p2pcli.exe.old"
  Delete /REBOOTOK "$INSTDIR\p2pcli-service.exe.old"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete /REBOOTOK "$INSTDIR\psmux.exe.old"
  Delete /REBOOTOK "$INSTDIR\p2pcli.exe.old"
  Delete /REBOOTOK "$INSTDIR\p2pcli-service.exe.old"
!macroend
