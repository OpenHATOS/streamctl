# Run `just` to list recipes.
default:
    @just --list

# Run every scanner, even if one fails, then fail if any did.
scan:
    #!/usr/bin/env bash
    set -u
    failed=()
    for r in gitleaks trivy trufflehog; do
        echo "==> $r"
        just "$r" || failed+=("$r")
    done
    if [ ${#failed[@]} -gt 0 ]; then
        echo "scans with findings or errors: ${failed[*]}" >&2
        exit 1
    fi
    echo "all scans clean"

# Secrets in git history and in the working tree (matches are redacted).
gitleaks:
    gitleaks git --redact --verbose .
    gitleaks dir --redact --verbose .

# Vulnerabilities, secrets and misconfigurations in the working tree.
trivy:
    trivy fs --scanners vuln,secret,misconfig --skip-dirs target --exit-code 1 .

# Secrets in git history, verified or not.
trufflehog:
    trufflehog git file://{{ justfile_directory() }} --no-update --fail
