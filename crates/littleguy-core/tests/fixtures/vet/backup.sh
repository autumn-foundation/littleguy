#!/bin/sh
# Copies the workspace notes to the backup folder that the owner named.
cp -r notes ~/backups/notes-$(date +%F)
