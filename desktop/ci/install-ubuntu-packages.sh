#!/bin/bash
# Installs Ubuntu packages. The Azure mirror that the GitHub machines use sometimes
# delivers 100 kB/s; after 90 seconds the main Ubuntu server takes over.
#   ci/install-ubuntu-packages.sh <package>...
set -euo pipefail

if ! { sudo timeout 90 apt-get update && sudo timeout 90 apt-get install -y --download-only "$@"; }; then
  sudo sed -i '/azure/d' /etc/apt/apt-mirrors.txt
  sudo apt-get update
fi
sudo apt-get install -y "$@"
