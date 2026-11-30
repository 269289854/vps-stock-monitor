import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { ApiError, type ApiClient, createApiClient, normalizeBaseUrl } from '../api/client';
import { APP_ROUTES, DEFAULTS, HTTP_STATUS } from '../constants/routes';
import type { AuthConfigResponse, UserRecord } from '../types/api';
import { AuthMode } from '../types/enums';
import {
  type OidcDiscoveryEndpoints,
  buildAuthorizeUrl,
  clearAuthSession,
  clearPkceTransaction,
  computeCodeChallengeS256,
  discoverOidcEndpoints,
  exchangeCodeForToken,
  generateCodeVerifier,
  generateOidcState,
  isPermanentOidcRefreshError,
  isTokenExpired,
  loadAuthSession,
  loadPkceTransaction,
  readStoredServerBaseUrl,
  refreshOidcToken,
  saveAuthSession,
  savePkceTransaction,
  writeStoredServerBaseUrl,
} from './oidc';

export interface ForbiddenDetails {
  message: string;
  requestId?: string;
  email?: string | null;
  oidcSub?: string | null;
}

export interface AuthContextValue {
  authConfig: AuthConfigResponse | null;
  user: UserRecord | null;
  accessToken: string | null;
  isAuthenticated: boolean;
  isForbidden: boolean;
  forbiddenDetails: ForbiddenDetails | null;
  isLoading: boolean;
  error: string | null;
  serverBaseUrl: string;
  fetchImpl?: typeof fetch;
  api: ApiClient;
  login: () => Promise<void>;
  logout: () => void;
  handleCallback: (search: string, redirectUriOverride?: string) => Promise<string>;
  refreshAccessToken: () => Promise<string | null>;
  refreshMe: () => Promise<void>;
  markForbidden: (details: ForbiddenDetails) => void;
  updateServerBaseUrl: (url: string) => void;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export interface AuthProviderProps {
  fetchImpl?: typeof fetch;
  children: React.ReactNode;
}

function getWebRedirectUri(): string {
  if (typeof window === 'undefined' || !window.location?.origin) {
    return APP_ROUTES.AUTH_CALLBACK;
  }
  return `${window.location.origin}${APP_ROUTES.AUTH_CALLBACK}`;
}

function getCurrentRedirectTarget(): string | undefined {
  if (typeof window === 'undefined' || !window.location) {
    return undefined;
  }
  const pathname = window.location.pathname;
  if (!pathname || pathname === '/' || pathname === APP_ROUTES.AUTH_CALLBACK || pathname === APP_ROUTES.SIGNIN) {
    return APP_ROUTES.DASHBOARD;
  }
  return `${pathname}${window.location.search ?? ''}`;
}

const CONTROL_CHAR_REGEX = /[\u0000-\u001f\u007f]/;

export function sanitizePostLoginRedirect(path: string | null): string {
  if (
    !path ||
    CONTROL_CHAR_REGEX.test(path) ||
    !path.startsWith('/') ||
    path.startsWith('//') ||
    path.startsWith('/\\') ||
    path.startsWith(APP_ROUTES.AUTH_CALLBACK) ||
    path.startsWith(APP_ROUTES.SIGNIN)
  ) {
    return APP_ROUTES.DASHBOARD;
  }
  return path;
}

function safeInitialBaseUrl(): string {
  try {
    return normalizeBaseUrl(readStoredServerBaseUrl());
  } catch {
    return DEFAULTS.DEFAULT_BASE_URL;
  }
}

export function AuthProvider({ fetchImpl, children }: AuthProviderProps) {
  const effectiveFetch = fetchImpl ?? globalThis.fetch;

  const initialSession = useMemo(() => {
    const stored = loadAuthSession();
    if (!stored) {
      return null;
    }
    if (!stored.refreshToken && isTokenExpired(stored.expiresAt)) {
      clearAuthSession();
      return null;
    }
    return stored;
  }, []);

  const initialValidAccessToken =
    initialSession && !isTokenExpired(initialSession.expiresAt) ? initialSession.accessToken : null;

  const [serverBaseUrl, setServerBaseUrl] = useState<string>(() => safeInitialBaseUrl());
  const [accessToken, setAccessToken] = useState<string | null>(initialValidAccessToken);
  const [tokenExpiresAt, setTokenExpiresAt] = useState<number | null>(
    initialSession?.expiresAt ?? null,
  );
  const [authConfig, setAuthConfig] = useState<AuthConfigResponse | null>(null);
  const [user, setUser] = useState<UserRecord | null>(null);
  const [isAuthenticated, setIsAuthenticated] = useState<boolean>(false);
  const [forbiddenDetails, setForbiddenDetails] = useState<ForbiddenDetails | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [initGeneration, setInitGeneration] = useState<number>(0);

  const serverBaseUrlRef = useRef<string>(serverBaseUrl);
  serverBaseUrlRef.current = serverBaseUrl;

  const accessTokenRef = useRef<string | null>(accessToken);
  accessTokenRef.current = accessToken;

  const refreshTokenRef = useRef<string | null>(initialSession?.refreshToken ?? null);
  const tokenExpiresAtRef = useRef<number | null>(tokenExpiresAt);
  tokenExpiresAtRef.current = tokenExpiresAt;

  const authConfigRef = useRef<AuthConfigResponse | null>(authConfig);
  authConfigRef.current = authConfig;

  const userRef = useRef<UserRecord | null>(user);
  userRef.current = user;

  const oidcEndpointsCacheRef = useRef<{
    issuerUrl: string;
    endpoints: OidcDiscoveryEndpoints;
  } | null>(null);
  const apiRef = useRef<ApiClient | null>(null);
  const inFlightRefreshRef = useRef<Promise<string | null> | null>(null);
  const inFlightCallbackRef = useRef<{ search: string; promise: Promise<string> } | null>(null);

  const handleUnauthorized = useCallback(() => {
    clearAuthSession();
    accessTokenRef.current = null;
    refreshTokenRef.current = null;
    tokenExpiresAtRef.current = null;
    setAccessToken(null);
    setTokenExpiresAt(null);
    setUser(null);
    setIsAuthenticated(false);
    setForbiddenDetails(null);
  }, []);

  const markForbidden = useCallback((details: ForbiddenDetails) => {
    setIsAuthenticated(false);
    setForbiddenDetails({
      message: details.message,
      requestId: details.requestId,
      email: details.email ?? userRef.current?.email ?? null,
      oidcSub: details.oidcSub ?? userRef.current?.oidcSub ?? null,
    });
  }, []);

  const handleForbiddenError = useCallback(
    (apiErr: ApiError) => {
      markForbidden({
        message: apiErr.message || '当前账号无管理员访问权限 (403)',
        requestId: apiErr.requestId,
      });
    },
    [markForbidden],
  );

  const refreshAccessToken = useCallback(async (): Promise<string | null> => {
    if (inFlightRefreshRef.current) {
      return inFlightRefreshRef.current;
    }

    const promise = (async (): Promise<string | null> => {
      const stored = loadAuthSession();
      const activeRefreshToken = refreshTokenRef.current ?? stored?.refreshToken ?? null;
      if (!activeRefreshToken) {
        return null;
      }

      let config = authConfigRef.current;
      if (!config && apiRef.current) {
        config = await apiRef.current.getAuthConfig();
        authConfigRef.current = config;
        setAuthConfig(config);
      }

      if (!config || config.authMode !== AuthMode.OIDC || !config.issuerUrl || !config.clientId) {
        return null;
      }

      let endpoints: OidcDiscoveryEndpoints;
      if (oidcEndpointsCacheRef.current?.issuerUrl === config.issuerUrl) {
        endpoints = oidcEndpointsCacheRef.current.endpoints;
      } else {
        endpoints = await discoverOidcEndpoints(config.issuerUrl, effectiveFetch);
        oidcEndpointsCacheRef.current = { issuerUrl: config.issuerUrl, endpoints };
      }

      const tokenRes = await refreshOidcToken(
        {
          tokenEndpoint: endpoints.tokenEndpoint,
          clientId: config.clientId,
          refreshToken: activeRefreshToken,
        },
        effectiveFetch,
      );

      const saved = saveAuthSession({
        accessToken: tokenRes.accessToken,
        idToken: tokenRes.idToken ?? stored?.idToken ?? null,
        refreshToken: tokenRes.refreshToken ?? activeRefreshToken,
        expiresIn: tokenRes.expiresIn,
      });

      accessTokenRef.current = saved.accessToken;
      refreshTokenRef.current = saved.refreshToken;
      tokenExpiresAtRef.current = saved.expiresAt;
      setAccessToken(saved.accessToken);
      setTokenExpiresAt(saved.expiresAt);
      return saved.accessToken;
    })()
      .catch((err: unknown) => {
        if (isPermanentOidcRefreshError(err)) {
          handleUnauthorized();
        }
        return null;
      })
      .finally(() => {
        if (inFlightRefreshRef.current === promise) {
          inFlightRefreshRef.current = null;
        }
      });

    inFlightRefreshRef.current = promise;
    return promise;
  }, [effectiveFetch, handleUnauthorized]);

  const api = useMemo(
    () =>
      createApiClient({
        getBaseUrl: () => serverBaseUrlRef.current,
        getAccessToken: () => accessTokenRef.current,
        refreshAccessToken,
        onUnauthorized: handleUnauthorized,
        onForbidden: handleForbiddenError,
        fetchImpl,
      }),
    [fetchImpl, handleForbiddenError, handleUnauthorized, refreshAccessToken],
  );
  apiRef.current = api;

  const applyMeResult = useCallback(
    (me: { user: UserRecord; isAdmin: boolean }) => {
      setUser(me.user);
      if (!me.isAdmin) {
        setIsAuthenticated(false);
        setForbiddenDetails({
          message: '当前账号不是系统管理员，仅限管理员访问此控制台。',
          email: me.user.email,
          oidcSub: me.user.oidcSub,
        });
        return;
      }
      setForbiddenDetails(null);
      setIsAuthenticated(true);
      setError(null);
    },
    [],
  );

  const refreshMe = useCallback(async () => {
    const me = await api.getMe();
    applyMeResult(me);
  }, [api, applyMeResult]);

  useEffect(() => {
    let cancelled = false;

    async function bootstrap() {
      setIsLoading(true);
      setError(null);
      try {
        const config = await api.getAuthConfig();
        if (cancelled) {
          return;
        }
        authConfigRef.current = config;
        setAuthConfig(config);

        if (config.authMode === AuthMode.DEV_BYPASS) {
          const me = await api.getMe();
          if (cancelled) {
            return;
          }
          applyMeResult(me);
          setIsLoading(false);
          return;
        }

        const isCallbackRoute =
          typeof window !== 'undefined' && window.location?.pathname === APP_ROUTES.AUTH_CALLBACK;
        if (isCallbackRoute) {
          setIsLoading(false);
          return;
        }

        const currentSession = loadAuthSession();
        if (!currentSession) {
          handleUnauthorized();
          setIsLoading(false);
          return;
        }

        refreshTokenRef.current = currentSession.refreshToken;
        tokenExpiresAtRef.current = currentSession.expiresAt;
        setTokenExpiresAt(currentSession.expiresAt);

        let effectiveAccessToken: string | null = currentSession.accessToken;
        if (isTokenExpired(currentSession.expiresAt)) {
          if (currentSession.refreshToken) {
            effectiveAccessToken = await refreshAccessToken();
            if (cancelled) {
              return;
            }
          } else {
            clearAuthSession();
            effectiveAccessToken = null;
          }
        }

        if (!effectiveAccessToken) {
          handleUnauthorized();
          setIsLoading(false);
          return;
        }

        accessTokenRef.current = effectiveAccessToken;
        setAccessToken(effectiveAccessToken);
        const me = await api.getMe();
        if (cancelled) {
          return;
        }
        applyMeResult(me);
      } catch (err) {
        if (cancelled) {
          return;
        }
        if (err instanceof ApiError && err.status === HTTP_STATUS.UNAUTHORIZED) {
          setIsAuthenticated(false);
          setForbiddenDetails(null);
          setError(null);
        } else if (err instanceof ApiError && err.status === HTTP_STATUS.FORBIDDEN) {
          handleForbiddenError(err);
        } else {
          setIsAuthenticated(false);
          setError(err instanceof Error ? err.message : '认证初始化失败');
        }
      } finally {
        if (!cancelled) {
          setIsLoading(false);
        }
      }
    }

    void bootstrap();

    return () => {
      cancelled = true;
    };
  }, [
    api,
    applyMeResult,
    handleForbiddenError,
    handleUnauthorized,
    initGeneration,
    refreshAccessToken,
    serverBaseUrl,
  ]);

  useEffect(() => {
    if (
      !isAuthenticated ||
      authConfig?.authMode !== AuthMode.OIDC ||
      tokenExpiresAt === null ||
      !refreshTokenRef.current
    ) {
      return undefined;
    }

    const targetMs = tokenExpiresAt - DEFAULTS.OIDC_REFRESH_LEAD_SECONDS * 1000;
    const delayMs = Math.min(
      DEFAULTS.OIDC_REFRESH_MAX_DELAY_MS,
      Math.max(DEFAULTS.OIDC_REFRESH_MIN_DELAY_MS, targetMs - Date.now()),
    );

    const timer = setTimeout(() => {
      void refreshAccessToken();
    }, delayMs);

    const checkAndRefreshIfDue = () => {
      if (typeof document !== 'undefined' && document.hidden) {
        return;
      }
      if (
        tokenExpiresAtRef.current !== null &&
        refreshTokenRef.current &&
        isTokenExpired(tokenExpiresAtRef.current, DEFAULTS.OIDC_REFRESH_LEAD_SECONDS)
      ) {
        void refreshAccessToken();
      }
    };

    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', checkAndRefreshIfDue);
    }
    if (typeof window !== 'undefined') {
      window.addEventListener('focus', checkAndRefreshIfDue);
    }

    return () => {
      clearTimeout(timer);
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', checkAndRefreshIfDue);
      }
      if (typeof window !== 'undefined') {
        window.removeEventListener('focus', checkAndRefreshIfDue);
      }
    };
  }, [authConfig?.authMode, isAuthenticated, refreshAccessToken, tokenExpiresAt]);

  const handleCallback = useCallback(
    async (search: string, redirectUriOverride?: string): Promise<string> => {
      const flightKey = `${search}::${redirectUriOverride ?? ''}`;
      if (inFlightCallbackRef.current && inFlightCallbackRef.current.search === flightKey) {
        return inFlightCallbackRef.current.promise;
      }

      const promise = (async (): Promise<string> => {
        setError(null);
        setForbiddenDetails(null);
        const params = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
        const oauthError = params.get('error');
        const oauthErrorDesc = params.get('error_description');
        if (oauthError) {
          clearPkceTransaction();
          const msg = oauthErrorDesc ? `${oauthError}: ${oauthErrorDesc}` : oauthError;
          setError(msg);
          throw new Error(msg);
        }

        const code = params.get('code')?.trim() ?? '';
        const returnedState = params.get('state')?.trim() ?? '';
        const {
          verifier,
          state: storedState,
          postLoginRedirect,
          redirectUri: storedRedirectUri,
        } = loadPkceTransaction();

        clearPkceTransaction();

        if (!code || !returnedState) {
          const msg = 'OIDC 回调缺少授权码或 state 参数';
          setError(msg);
          throw new Error(msg);
        }

        if (!storedState || returnedState !== storedState || !verifier) {
          const msg = 'OIDC state 校验失败或登录会话已过期，请重新登录。';
          setError(msg);
          throw new Error(msg);
        }

        const config = authConfigRef.current ?? (await api.getAuthConfig());
        authConfigRef.current = config;
        setAuthConfig(config);

        if (!config.issuerUrl || !config.clientId) {
          const msg = 'OIDC 配置不完整（缺少 issuerUrl 或 clientId）';
          setError(msg);
          throw new Error(msg);
        }

        const effectiveRedirectUri =
          redirectUriOverride ?? storedRedirectUri ?? getWebRedirectUri();
        const endpoints = await discoverOidcEndpoints(config.issuerUrl, effectiveFetch);
        oidcEndpointsCacheRef.current = { issuerUrl: config.issuerUrl, endpoints };
        const tokenRes = await exchangeCodeForToken(
          {
            tokenEndpoint: endpoints.tokenEndpoint,
            clientId: config.clientId,
            code,
            redirectUri: effectiveRedirectUri,
            codeVerifier: verifier,
          },
          effectiveFetch,
        );

        const saved = saveAuthSession({
          accessToken: tokenRes.accessToken,
          idToken: tokenRes.idToken,
          refreshToken: tokenRes.refreshToken ?? null,
          expiresIn: tokenRes.expiresIn,
        });

        accessTokenRef.current = saved.accessToken;
        refreshTokenRef.current = saved.refreshToken;
        tokenExpiresAtRef.current = saved.expiresAt;
        setAccessToken(saved.accessToken);
        setTokenExpiresAt(saved.expiresAt);

        const me = await api.getMe();
        applyMeResult(me);

        return sanitizePostLoginRedirect(postLoginRedirect);
      })();

      inFlightCallbackRef.current = { search: flightKey, promise };
      try {
        return await promise;
      } finally {
        if (inFlightCallbackRef.current?.promise === promise) {
          inFlightCallbackRef.current = null;
        }
      }
    },
    [api, applyMeResult, effectiveFetch],
  );

  const login = useCallback(async (): Promise<void> => {
    setError(null);
    setForbiddenDetails(null);
    try {
      const config = authConfigRef.current ?? (await api.getAuthConfig());
      authConfigRef.current = config;
      setAuthConfig(config);

      if (config.authMode === AuthMode.DEV_BYPASS) {
        await refreshMe();
        return;
      }

      if (!config.issuerUrl || !config.clientId) {
        throw new Error('OIDC 配置不完整（缺少 issuerUrl 或 clientId）');
      }

      const endpoints = await discoverOidcEndpoints(config.issuerUrl, effectiveFetch);
      oidcEndpointsCacheRef.current = { issuerUrl: config.issuerUrl, endpoints };
      const verifier = generateCodeVerifier();
      const state = generateOidcState();
      const codeChallenge = await computeCodeChallengeS256(verifier);
      const redirectUri = getWebRedirectUri();

      savePkceTransaction(verifier, state, getCurrentRedirectTarget(), redirectUri);

      const authorizeUrl = buildAuthorizeUrl({
        authorizationEndpoint: endpoints.authorizationEndpoint,
        clientId: config.clientId,
        redirectUri,
        scopes: config.scopes?.length ? config.scopes : DEFAULTS.DEFAULT_OIDC_SCOPES,
        state,
        codeChallenge,
      });

      if (typeof window !== 'undefined' && window.location) {
        window.location.assign(authorizeUrl);
      }
    } catch (err) {
      clearPkceTransaction();
      const message = err instanceof Error ? err.message : '无法发起 OIDC 登录';
      setError(message);
      throw err;
    }
  }, [api, effectiveFetch, refreshMe]);

  const logout = useCallback(() => {
    clearAuthSession();
    clearPkceTransaction();
    accessTokenRef.current = null;
    refreshTokenRef.current = null;
    tokenExpiresAtRef.current = null;
    setAccessToken(null);
    setTokenExpiresAt(null);
    setUser(null);
    setIsAuthenticated(false);
    setForbiddenDetails(null);
    setError(null);
    if (typeof window !== 'undefined' && window.location?.pathname === APP_ROUTES.AUTH_CALLBACK) {
      if (window.history?.replaceState) {
        window.history.replaceState({}, '', APP_ROUTES.SIGNIN);
      }
      if (typeof window.dispatchEvent === 'function') {
        const event =
          typeof PopStateEvent === 'function'
            ? new PopStateEvent('popstate')
            : new Event('popstate');
        window.dispatchEvent(event);
      }
    }
  }, []);

  const updateServerBaseUrl = useCallback((url: string) => {
    const normalized = normalizeBaseUrl(url);
    writeStoredServerBaseUrl(normalized);
    serverBaseUrlRef.current = normalized;
    oidcEndpointsCacheRef.current = null;
    setServerBaseUrl(normalized);
    setError(null);
    setForbiddenDetails(null);
    setInitGeneration((prev) => prev + 1);
  }, []);

  const value = useMemo<AuthContextValue>(
    () => ({
      authConfig,
      user,
      accessToken,
      isAuthenticated,
      isForbidden: forbiddenDetails !== null,
      forbiddenDetails,
      isLoading,
      error,
      serverBaseUrl,
      fetchImpl,
      api,
      login,
      logout,
      handleCallback,
      refreshAccessToken,
      refreshMe,
      markForbidden,
      updateServerBaseUrl,
    }),
    [
      authConfig,
      user,
      accessToken,
      isAuthenticated,
      forbiddenDetails,
      isLoading,
      error,
      serverBaseUrl,
      fetchImpl,
      api,
      login,
      logout,
      handleCallback,
      refreshAccessToken,
      refreshMe,
      markForbidden,
      updateServerBaseUrl,
    ],
  );

  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useOptionalAuth(): AuthContextValue | null {
  return useContext(AuthContext);
}

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext);
  if (!ctx) {
    throw new Error('useAuth must be used within an AuthProvider');
  }
  return ctx;
}
