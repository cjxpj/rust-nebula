@echo off
chcp 65001 >nul
cd /d "%~dp0server"
echo 启动基岩版 + LeviLamina + Pier + 星云桥接...
bedrock_server_mod.exe
