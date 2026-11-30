import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { StrictMode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { AuthCallbackPage } from './AuthCallbackPage';
import { AuthProvider, sanitizePostLoginRedirect } from './AuthProvider';
import {
  buildAuthorizeUrl,
  bytesToBase64Url,
  clearAuthSession,
  clearPkceTransaction,
  computeCodeChallengeS256,
  savePkceTransaction,
  sha256Fallback,
} from './oidc';

describe('OIDC PKCE & pure-TS SHA-256 fallback', () => {
  beforeEach(() => {
    window.sessionStorage.clear();
    window.localStorage.clear();
    clearAuthSession();
    clearPkceTransaction();
    window.history.pushState({}, '', '/');
  });

  it('computes RFC 7636 S256 challenge using pure-TS SHA-256 fallback when crypto.subtle is unavailable', async () => {
    const verifier = 'dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk';
    const expectedChallenge = 'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM';

    const fallbackChallenge = bytesToBase64Url(
      sha256Fallback(new TextEncoder().encode(verifier)),
    );
    expect(fallbackChallenge).toBe(expectedChallenge);

    const originalCrypto = globalThis.crypto;
    Object.defineProperty(globalThis, 'crypto', {
      configurable: true,
      value: {
        getRandomValues: originalCrypto.getRandomValues.bind(originalCrypto),
        subtle: undefined,
      },
    });
    try {
      const challenge = await computeCodeChallengeS256(verifier);
      expect(challenge).toBe(expectedChallenge);
    } finally {
      Object.defineProperty(globalThis, 'crypto', {
        configurable: true,
        value: originalCrypto,
      });
    }
  });

  it('builds OIDC authorize URL with S256 PKCE parameters and sanitizes open redirects', () => {
    const url = buildAuthorizeUrl({
      authorizationEndpoint: 'https://sso.example.com/authorize',
      clientId: 'vsm-web',
      redirectUri: 'https://monitor.example.com/auth/callback',
      state: 'state-123',
      codeChallenge: 'challenge-xyz',
    });
    const parsed = new URL(url);
    expect(parsed.searchParams.get('response_type')).toBe('code');
    expect(parsed.searchParams.get('code_challenge_method')).toBe('S256');
    expect(parsed.searchParams.get('code_challenge')).toBe('challenge-xyz');

    expect(sanitizePostLoginRedirect('//evil.example.com')).toBe('/');
    expect(sanitizePostLoginRedirect('/\\evil.example.com')).toBe('/');
    expect(sanitizePostLoginRedirect('https://evil.example.com')).toBe('/');
    expect(sanitizePostLoginRedirect('/auth/callback?code=1')).toBe('/');
    expect(sanitizePostLoginRedirect('/signin')).toBe('/');
    expect(sanitizePostLoginRedirect('/signin?next=/')).toBe('/');
    expect(sanitizePostLoginRedirect('/\t/evil.example.com')).toBe('/');
    expect(sanitizePostLoginRedirect('/path\n')).toBe('/');
    expect(sanitizePostLoginRedirect('/path\u0000')).toBe('/');
    expect(sanitizePostLoginRedirect('/path\u007f')).toBe('/');
    expect(sanitizePostLoginRedirect('/?view=group')).toBe('/?view=group');
  });

  it('supports dev_bypass mode and renders DashboardPage automatically', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/config')) {
        return new Response(
          JSON.stringify({ authMode: 'dev_bypass', issuerUrl: null, clientId: null, scopes: [] }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/auth/me')) {
        return new Response(
          JSON.stringify({
            id: 'u-1',
            oidcSub: 'dev-admin',
            email: 'admin@example.com',
            displayName: 'Local Admin',
            role: 'admin',
            createdAt: '2026-11-30T00:00:00Z',
            lastLoginAt: null,
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (
        url.endsWith('/api/v1/groups') ||
        url.endsWith('/api/v1/targets') ||
        url.endsWith('/api/v1/promos') ||
        url.endsWith('/api/v1/alerts')
      ) {
        return new Response(JSON.stringify([]), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response('', { status: 200 });
    }) as unknown as typeof fetch;

    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText('Local Admin')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /全量探测/ })).toBeInTheDocument();
    });
  });

  it('renders ForbiddenPage on 403 error with requestId and sign-out button', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/config')) {
        return new Response(
          JSON.stringify({ authMode: 'dev_bypass', issuerUrl: null, clientId: null, scopes: [] }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/auth/me')) {
        return new Response(
          JSON.stringify({
            code: 'FORBIDDEN',
            message: 'Admin role required',
            requestId: 'req-403-xyz',
          }),
          {
            status: 403,
            headers: {
              'content-type': 'application/json',
              'x-request-id': 'req-403-xyz',
            },
          },
        );
      }
      return new Response('', { status: 404 });
    }) as unknown as typeof fetch;

    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText(/HTTP 403 · FORBIDDEN/)).toBeInTheDocument();
      expect(screen.getByText(/Admin role required/)).toBeInTheDocument();
      expect(screen.getByText('req-403-xyz')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /退出登录并切换账号/ })).toBeInTheDocument();
    });
  });

  it('renders ForbiddenPage when /auth/me returns isAdmin: false', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/config')) {
        return new Response(
          JSON.stringify({ authMode: 'dev_bypass', issuerUrl: null, clientId: null, scopes: [] }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/auth/me')) {
        return new Response(
          JSON.stringify({
            isAdmin: false,
            user: {
              id: 'u-2',
              oidcSub: 'viewer-sub',
              email: 'viewer@example.com',
              displayName: 'Viewer',
              role: 'viewer',
              createdAt: '2026-11-30T00:00:00Z',
              lastLoginAt: null,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response('', { status: 404 });
    }) as unknown as typeof fetch;

    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText(/无权限访问/)).toBeInTheDocument();
      expect(screen.getByText('viewer@example.com')).toBeInTheDocument();
    });
  });

  it('executes OIDC callback code exchange only once under React StrictMode', async () => {
    savePkceTransaction(
      'verifier-secret-123',
      'state-abc',
      '/',
      'http://localhost:3000/auth/callback',
    );

    let tokenPostCount = 0;
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/config')) {
        return new Response(
          JSON.stringify({
            authMode: 'oidc',
            issuerUrl: 'https://sso.example.com/o/vsm',
            clientId: 'vsm-client',
            scopes: ['openid', 'profile'],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/.well-known/openid-configuration')) {
        return new Response(
          JSON.stringify({
            authorization_endpoint: 'https://sso.example.com/authorize',
            token_endpoint: 'https://sso.example.com/token',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url === 'https://sso.example.com/token') {
        tokenPostCount += 1;
        return new Response(
          JSON.stringify({
            access_token: 'test-access-token',
            refresh_token: 'test-refresh-token',
            expires_in: 3600,
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/auth/me')) {
        return new Response(
          JSON.stringify({
            id: 'u-admin',
            oidcSub: 'admin-sub',
            email: 'admin@example.com',
            displayName: 'Admin',
            role: 'admin',
            createdAt: '2026-11-30T00:00:00Z',
            lastLoginAt: null,
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response('Not found', { status: 404 });
    }) as unknown as typeof fetch;

    const onSuccess = vi.fn();
    render(
      <StrictMode>
        <AuthProvider fetchImpl={fetchMock}>
          <AuthCallbackPage
            search="?code=auth-code-1&state=state-abc"
            onSuccess={onSuccess}
            onBackToLogin={vi.fn()}
          />
        </AuthProvider>
      </StrictMode>,
    );

    await waitFor(() => {
      expect(onSuccess).toHaveBeenCalledWith('/');
    });
    expect(tokenPostCount).toBe(1);
  });

  it('transitions cleanly from /auth/callback 403 ForbiddenPage logout to SignInPage without re-mounting AuthCallbackPage', async () => {
    window.history.pushState({}, '', '/auth/callback?code=abc&state=st2');
    savePkceTransaction(
      'verifier-secret-403',
      'st2',
      '/',
      'http://localhost:3000/auth/callback',
    );

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/config')) {
        return new Response(
          JSON.stringify({
            authMode: 'oidc',
            issuerUrl: 'https://sso.example.com/o/vsm',
            clientId: 'vsm-client',
            scopes: ['openid', 'profile', 'email'],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/.well-known/openid-configuration')) {
        return new Response(
          JSON.stringify({
            authorization_endpoint: 'https://sso.example.com/authorize',
            token_endpoint: 'https://sso.example.com/token',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url === 'https://sso.example.com/token') {
        return new Response(
          JSON.stringify({
            access_token: 'non-admin-access-token',
            refresh_token: 'non-admin-refresh-token',
            expires_in: 3600,
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/auth/me')) {
        return new Response(
          JSON.stringify({
            code: 'FORBIDDEN',
            message: 'Admin role required',
            requestId: 'req-cb-403',
          }),
          {
            status: 403,
            headers: {
              'content-type': 'application/json',
              'x-request-id': 'req-cb-403',
            },
          },
        );
      }
      return new Response('Not found', { status: 404 });
    }) as unknown as typeof fetch;

    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText(/HTTP 403 · FORBIDDEN/)).toBeInTheDocument();
      expect(screen.getByText('req-cb-403')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /退出登录并切换账号/ }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /使用 Authentik OIDC 登录/ })).toBeInTheDocument();
    });
    expect(screen.queryByText(/登录回调失败/)).not.toBeInTheDocument();
    expect(window.location.pathname).toBe('/signin');
    expect(window.location.search).toBe('');
  });
});
