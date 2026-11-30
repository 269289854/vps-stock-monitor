#!/usr/bin/env python3
"""Scan the public repository tree for forbidden secrets, PII, or private host IPs."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

_ASCII_LEFT = r"(?<![A-Za-z0-9_])"
_ASCII_RIGHT = r"(?![A-Za-z0-9_])"
_OPT_QUOTE = r"[\x22\x27]?"


def _dotted(*parts: str) -> str:
    return r"\.".join(parts)


def _private_ip_pattern() -> re.Pattern[str]:
    ips = [
        _dotted("64", "83", "53", "215"),
        _dotted("141", "98", "196", "116"),
        _dotted("61", "124", "1", "9"),
        _dotted("23", "185", "168", "200"),
        _dotted("23", "169", "184", "147"),
        _dotted("180", "76", "247", "127"),
        _dotted("81", "69", "163", "191"),
        _dotted("149", "104", "6", "207"),
    ]
    return re.compile(r"(?<!\d)(?:" + "|".join(ips) + r")(?!\d)")


def _personal_domain_pattern() -> re.Pattern[str]:
    domains = [
        _dotted("yizhi" + "meng", "uk"),
        _dotted("buziyou" + "delihua", "com"),
        _dotted("you" + "ye", "edu", "rs"),
    ]
    return re.compile(r"(?:" + "|".join(domains) + r")", re.IGNORECASE)


def _personal_email_pattern() -> re.Pattern[str]:
    providers = "|".join(["gm" + "ail", "q" + "q", "16" + "3"])
    return re.compile(r"[A-Za-z0-9._%+-]+@" + f"(?:{providers})" + r"\." + "com", re.IGNORECASE)


FORBIDDEN_PATTERNS: list[tuple[str, re.Pattern[str]]] = [
    ("private_host_ip", _private_ip_pattern()),
    ("personal_domain", _personal_domain_pattern()),
    ("personal_email", _personal_email_pattern()),
    (
        "mixed_64char_token",
        re.compile(
            r"(?<![A-Za-z0-9_+/])(?=[A-Za-z0-9]{64}(?![A-Za-z0-9_+/=]))"
            r"(?=[A-Za-z0-9]*[A-Z])(?=[A-Za-z0-9]*[a-z])(?=[A-Za-z0-9]*\d)"
            r"[A-Za-z0-9]{64}(?![A-Za-z0-9_+/=])"
        ),
    ),
    (
        "openai_or_deepseek_key",
        re.compile(rf"{_ASCII_LEFT}" + "s" + r"k-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}" + _ASCII_RIGHT),
    ),
    (
        "github_token",
        re.compile(
            rf"{_ASCII_LEFT}(?:"
            + "gh"
            + r"p_[A-Za-z0-9]{20,}|"
            + "gh"
            + r"o_[A-Za-z0-9]{20,}|"
            + "github_"
            + r"pat_[A-Za-z0-9_]{20,}"
            + rf"){_ASCII_RIGHT}"
        ),
    ),
    (
        "cloudflare_token",
        re.compile(rf"{_ASCII_LEFT}" + "cf" + r"at_[A-Za-z0-9_-]{10,}" + _ASCII_RIGHT),
    ),
    (
        "private_key_pem",
        re.compile(r"-----BEGIN " + r"(?:RSA |OPENSSH |EC |DSA |PGP )?" + r"PRIVATE KEY-----"),
    ),
    (
        "dsn_with_password",
        re.compile(
            r"(?:postgres(?:ql)?(?:\+asyncpg)?|redis|rediss):"
            + "//"
            + r"[^:\s/@]*:(?!change_me\b|password\b|postgres\b|REPLACE_WITH\b|<)[^@\s/]{6,}@",
            re.IGNORECASE,
        ),
    ),
    (
        "password_or_master_key_assignment",
        re.compile(
            rf"{_ASCII_LEFT}{_OPT_QUOTE}"
            r"(?:SSH_PASS(?:WORD)?|DB_PASSWORD|POSTGRES_PASSWORD|REDIS_PASSWORD"
            r"|SMTP_(?:APP_)?PASSWORD|APP_MASTER_KEY_B64|OIDC_CLIENT_SECRET"
            r"|CLOUDFLARE_API_TOKEN|CF_API_TOKEN|GITHUB_TOKEN|GH_TOKEN"
            rf"|METRICS_TOKEN|ADMIN_PASSWORD){_OPT_QUOTE}{_ASCII_RIGHT}\s*[:=]\s*"
            r"(?![\x22\x27]?(?:REPLACE_WITH|replace-with|change_me|your_|test[-_]|dummy|example|placeholder|<|\*|SecretStr\b|str\b|None\b))"
            r"[\x22\x27]?[^\s\x22\x27,;}]{8,}",
            re.IGNORECASE,
        ),
    ),
    (
        "bearer_token_literal",
        re.compile(
            "Authori"
            + r"zation:\s*(?:Bearer|Basic|Token)\s+"
            + r"(?!<|REPLACE_WITH|test|dummy|\*{4})[^\s\x22\x27,;}]{16,}",
            re.IGNORECASE,
        ),
    ),
]

SKIP_DIRS = {
    ".git",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "node_modules",
    "target",
    "dist",
    "build",
    ".wrangler",
    "coverage",
    ".agents",
}


def is_forbidden_filename(name: str) -> bool:
    if name == ".env.example":
        return False
    if name == ".env" or name.startswith(".env."):
        return True
    if name.endswith((".secret", ".pem", ".key", ".db", ".sqlite", ".sqlite3")):
        return True
    return name.startswith(("id_rsa", "id_ed25519"))


def iter_candidate_files(root: Path = ROOT, exclude_self: bool = False) -> list[Path]:
    resolved_self = Path(__file__).resolve()
    result = subprocess.run(
        [
            "git",
            "-C",
            str(root),
            "-c",
            "core.quotepath=false",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode == 0 and result.stdout.strip():
        files = [root / line for line in result.stdout.splitlines() if line.strip()]
        return [
            p
            for p in files
            if p.is_file() and (not exclude_self or p.resolve() != resolved_self)
        ]

    collected: list[Path] = []
    for path in root.rglob("*"):
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        if path.is_file() and (not exclude_self or path.resolve() != resolved_self):
            collected.append(path)
    return collected


def scan_file(path: Path, root: Path = ROOT) -> list[str]:
    rel = path.relative_to(root)
    if is_forbidden_filename(path.name):
        return [f"{rel.as_posix()}: forbidden secret filename"]

    try:
        content = path.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return []

    findings: list[str] = []
    for lineno, line in enumerate(content.splitlines(), start=1):
        for label, pattern in FORBIDDEN_PATTERNS:
            if pattern.search(line):
                findings.append(f"{rel.as_posix()}:{lineno}: matched {label}")
    return findings


def scan_repository(root: Path = ROOT, exclude_self: bool = False) -> list[str]:
    findings: list[str] = []
    for path in iter_candidate_files(root=root, exclude_self=exclude_self):
        findings.extend(scan_file(path, root=root))
    return findings


def main() -> int:
    findings = scan_repository(root=ROOT, exclude_self=False)
    if findings:
        print("FAIL: potential secret/PII leakage detected:")
        for item in findings:
            print(f"  - {item}")
        return 1

    print("PASS: 0 findings")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
