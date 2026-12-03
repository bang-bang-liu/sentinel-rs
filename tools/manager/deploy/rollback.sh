#!/bin/sh
set -eu
# Keep all account updates and offer history made since migration.
# The previous releases/configs remain in their original installation paths.
systemctl stop sentinel-manager
systemctl disable sentinel-manager
systemctl enable sentinel-offers sentinel-relogin
systemctl start sentinel-offers sentinel-relogin
systemctl is-active sentinel-offers sentinel-relogin
