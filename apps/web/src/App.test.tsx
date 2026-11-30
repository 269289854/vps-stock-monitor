import { render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { App } from './App';

describe('App entry routing', () => {
  it('renders SignInPage when auth/config returns oidc and no session exists', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/auth/config')) {
        return new Response(
          JSON.stringify({
            authMode: 'oidc',
            issuerUrl: 'https://sso.example.com/application/o/vsm/',
            clientId: 'vsm-web-client',
            scopes: ['openid', 'profile', 'email'],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response('Not found', { status: 404 });
    }) as unknown as typeof fetch;

    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'VPS Stock Monitor' })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /使用 Authentik OIDC 登录/ })).toBeInTheDocument();
    });
  });
});
