# Patterm maintainer commands. `just` on its own lists them and changes nothing.
#
# Android release signing keeps the key in Vaultwarden, through the bw CLI, and
# nowhere else. See ui/android/README.md#release-signing.

set shell := ["bash", "-euo", "pipefail", "-c"]
set positional-arguments := true

# List the recipes
default:
    @just --justfile "{{ justfile() }}" --list

# Make a new Android release key and store it in Vaultwarden (refuses if one is stored)
android-key-create:
    bash "{{ justfile_directory() }}/scripts/release/android-key.sh" create

# Store an existing keystore in Vaultwarden; prompts for its passwords and leaves the file alone
[no-cd]
android-key-import keystore alias="":
    bash "{{ justfile_directory() }}/scripts/release/android-key.sh" import "$1" "$2"

# Check the stored key opens and print its alias and certificate (metadata only, no secrets)
android-key-show:
    bash "{{ justfile_directory() }}/scripts/release/android-key.sh" show

# Check the stored key, then set the 4 secrets and certificate variable in hjbdev/patterm's release environment
android-release-upload:
    bash "{{ justfile_directory() }}/scripts/release/android-key.sh" upload
