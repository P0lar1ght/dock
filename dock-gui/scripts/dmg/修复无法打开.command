#!/bin/sh
# Dock 还没做苹果签名：从网上下载后，macOS 会说「已损坏，无法打开」或「无法验证开发者」。
# 这个脚本去掉下载时打上的隔离标记（com.apple.quarantine），然后打开 Dock。
# 只动 /Applications/Dock.app，不改系统设置。
APP="/Applications/Dock.app"
if [ ! -d "$APP" ]; then
  echo "没找到 $APP：先把 Dock 拖进「应用程序」文件夹，再双击这个脚本。"
  printf "按回车关闭…"; read -r _
  exit 1
fi
if xattr -dr com.apple.quarantine "$APP"; then
  echo "好了，正在打开 Dock。以后直接从「应用程序」或启动台打开就行。"
  open "$APP"
else
  echo "没去掉（权限不够？）。在终端里执行：sudo xattr -dr com.apple.quarantine \"$APP\""
  printf "按回车关闭…"; read -r _
fi
