@echo off
rem Opens Claude Code with the claudechat Matrix channel (phone chat). Normal "claude" does not load it.
wallenv run -- claude --mcp-config "C:/Users/nicol/Documents/importante_nicolas/nct/proyectos/claudechat/claudechat.mcp.json" --dangerously-load-development-channels server:claudechat %*
