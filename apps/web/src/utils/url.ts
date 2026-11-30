export type SafeUrlValidationResult =
  | { valid: true; url: string }
  | { valid: false; error: string };

const CONTROL_CHAR_REGEX = /[\u0000-\u001f\u007f]/;

/**
 * Validates that `raw` is a syntactically valid `http://` or `https://` URL
 * without control characters, embedded credentials, or an empty host.
 * Mirrors `crates/vsm-core/src/url_guard.rs`.
 */
export function validateSafeHttpUrl(raw: string | null | undefined): SafeUrlValidationResult {
  if (typeof raw !== 'string') {
    return { valid: false, error: 'URL 不能为空' };
  }
  if (CONTROL_CHAR_REGEX.test(raw)) {
    return { valid: false, error: 'URL 不能包含控制字符' };
  }
  const trimmed = raw.trim();
  if (!trimmed) {
    return { valid: false, error: 'URL 不能为空' };
  }

  const lower = trimmed.toLowerCase();
  let afterScheme: string | null = null;
  if (lower.startsWith('http://')) {
    afterScheme = trimmed.slice(7);
  } else if (lower.startsWith('https://')) {
    afterScheme = trimmed.slice(8);
  } else {
    try {
      const probe = new URL(trimmed);
      if (probe.protocol !== 'http:' && probe.protocol !== 'https:') {
        return {
          valid: false,
          error: `不允许的 URL 协议 '${probe.protocol.replace(/:$/, '')}'`,
        };
      }
    } catch {
      // Fall through to missing authority separator error.
    }
    return {
      valid: false,
      error: "URL 必须使用显式 'http://' 或 'https://' 协议前缀",
    };
  }

  const sepIdx = afterScheme.search(/[/\\?#]/);
  const authority = sepIdx === -1 ? afterScheme : afterScheme.slice(0, sepIdx);
  if (!authority) {
    return { valid: false, error: 'URL 必须包含有效的主机名' };
  }

  if (authority.includes('@')) {
    return { valid: false, error: 'URL 禁止包含内嵌认证凭据 (@)' };
  }

  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return {
        valid: false,
        error: `不允许的 URL 协议 '${parsed.protocol.replace(/:$/, '')}'`,
      };
    }
    if (parsed.username !== '' || parsed.password !== '') {
      return { valid: false, error: 'URL 禁止包含内嵌认证凭据' };
    }
    if (!parsed.hostname || !parsed.hostname.trim()) {
      return { valid: false, error: 'URL 必须包含有效的主机名' };
    }
    return { valid: true, url: parsed.toString() };
  } catch {
    return { valid: false, error: 'URL 格式无效' };
  }
}

export function isAllowedExternalUrl(rawUrl: string | null | undefined): boolean {
  return validateSafeHttpUrl(rawUrl).valid;
}

export type OpenExternalUrlResult =
  | { opened: true; url: string }
  | { opened: false; error: string };

/**
 * Validates `rawUrl` against XSS/unsafe schemes and opens it in a new tab with
 * `noopener,noreferrer`. Never invokes `window.open` for rejected URLs.
 */
export function safeOpenExternalUrl(
  rawUrl: string | null | undefined,
  opener?: typeof window.open,
): OpenExternalUrlResult {
  const checked = validateSafeHttpUrl(rawUrl);
  if (!checked.valid) {
    return { opened: false, error: checked.error };
  }
  if (opener) {
    opener(checked.url, '_blank', 'noopener,noreferrer');
  } else {
    window.open(checked.url, '_blank', 'noopener,noreferrer');
  }
  return { opened: true, url: checked.url };
}
