@echo off
setlocal EnableExtensions DisableDelayedExpansion
title Set up Blob
set "BLOB_SETUP_EXE=%~dp0blob.exe"
if not defined BLOB_HOME set "BLOB_HOME=%USERPROFILE%\.blob"
echo.
echo Set up Blob
echo Your recovery phrase stays in this window. Keep it out of chats.
echo.
if exist "%BLOB_HOME%\config.toml" goto unlock
"%BLOB_SETUP_EXE%" init
if errorlevel 1 goto failed
:unlock
"%BLOB_SETUP_EXE%" daemon start
if errorlevel 1 goto failed
echo.
choice /C 12 /N /M "Install handoff skills for coding agents? [1=Yes, 2=No]: "
if errorlevel 255 goto failed
if not errorlevel 1 goto failed
if errorlevel 2 (set "BLOB_SETUP_SKILL=") else (set "BLOB_SETUP_SKILL=--skill")

:clients
echo.
echo Choose an app to connect. You can connect more than one.
echo 1. Claude Desktop
echo 2. Claude Code
echo 3. Codex
echo 4. OpenCode
echo 5. Cursor
echo 6. Google Antigravity
echo 7. Pi
echo 8. Continue
choice /C 12345678 /N /M "Choose 1-8: "
if errorlevel 255 goto failed
if errorlevel 8 goto firstuse
if errorlevel 7 goto pi
if errorlevel 6 goto antigravity
if errorlevel 5 goto cursor
if errorlevel 4 goto opencode
if errorlevel 3 goto codex
if errorlevel 2 goto claude_code
if errorlevel 1 goto claude_desktop
goto failed
:claude_desktop
"%BLOB_SETUP_EXE%" connect claude-desktop
goto connected
:claude_code
"%BLOB_SETUP_EXE%" connect claude-code %BLOB_SETUP_SKILL%
goto connected
:codex
"%BLOB_SETUP_EXE%" connect codex %BLOB_SETUP_SKILL%
goto connected
:opencode
"%BLOB_SETUP_EXE%" connect opencode %BLOB_SETUP_SKILL%
goto connected
:cursor
"%BLOB_SETUP_EXE%" connect cursor %BLOB_SETUP_SKILL%
goto connected
:antigravity
"%BLOB_SETUP_EXE%" connect antigravity %BLOB_SETUP_SKILL%
goto connected
:pi
"%BLOB_SETUP_EXE%" connect pi %BLOB_SETUP_SKILL%
:connected
if errorlevel 1 goto failed
goto clients

:firstuse
set "BLOB_SETUP_NOTE=hello-%RANDOM%-%RANDOM%.txt"
echo Hello from Blob|"%BLOB_SETUP_EXE%" put getting-started/%BLOB_SETUP_NOTE% --if-version 0 >nul
if errorlevel 1 goto failed
"%BLOB_SETUP_EXE%" get getting-started/%BLOB_SETUP_NOTE%
if errorlevel 1 goto failed
echo.
echo Locker check passed.
echo Fully quit and reopen your connected apps, then paste:
echo.
echo Use Blob to read %BLOB_SETUP_NOTE% from the getting-started namespace.
echo Show me its contents.
echo.
echo You should see: Hello from Blob
echo Try the same prompt in another connected app or a fresh chat.
echo Open a new terminal to use the blob command.
echo More help: https://blob.locker/docs/
echo.
pause
exit /b 0

:failed
echo.
echo Setup stopped. Your existing locker and settings have been kept.
echo Review the error above. Run blob doctor in a new terminal for help.
echo https://blob.locker/docs/quickstart/
echo.
pause
exit /b 1
