import { Loader2, Server } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { AuthCallbackPage } from './auth/AuthCallbackPage';
import { AuthProvider, useAuth } from './auth/AuthProvider';
import { APP_ROUTES } from './constants/routes';
import { DashboardPage } from './pages/DashboardPage';
import { ForbiddenPage } from './pages/ForbiddenPage';
import { SignInPage } from './pages/SignInPage';

function getCurrentPath(): string {
  if (typeof window === 'undefined' || !window.location) {
    return APP_ROUTES.DASHBOARD;
  }
  return window.location.pathname || APP_ROUTES.DASHBOARD;
}

function AppShell() {
  const { isAuthenticated, isForbidden, isLoading } = useAuth();
  const [pathname, setPathname] = useState<string>(() => getCurrentPath());

  useEffect(() => {
    const handlePopState = () => {
      setPathname(getCurrentPath());
    };
    window.addEventListener('popstate', handlePopState);
    return () => {
      window.removeEventListener('popstate', handlePopState);
    };
  }, []);

  const navigate = useCallback((nextPath: string, replace = false) => {
    if (typeof window !== 'undefined' && window.history) {
      if (replace && window.history.replaceState) {
        window.history.replaceState({}, '', nextPath);
      } else if (window.history.pushState) {
        window.history.pushState({}, '', nextPath);
      }
    }
    const cleanPath = nextPath.split('?')[0] || APP_ROUTES.DASHBOARD;
    setPathname(cleanPath);
  }, []);

  if (pathname === APP_ROUTES.AUTH_CALLBACK) {
    if (isForbidden) {
      return <ForbiddenPage onLogout={() => navigate(APP_ROUTES.SIGNIN, true)} />;
    }
    return (
      <AuthCallbackPage
        onSuccess={(redirectPath) => navigate(redirectPath)}
        onBackToLogin={() => navigate(APP_ROUTES.SIGNIN, true)}
      />
    );
  }

  if (isLoading) {
    return (
      <main className="flex min-h-screen items-center justify-center bg-slate-950 px-6 text-slate-100">
        <div className="flex items-center gap-3 rounded-xl border border-slate-800 bg-slate-900/70 px-6 py-5 shadow-lg">
          <Server className="h-6 w-6 text-emerald-400" aria-hidden="true" />
          <Loader2 className="h-5 w-5 animate-spin text-emerald-400" aria-hidden="true" />
          <div>
            <h1 className="text-base font-semibold tracking-tight">VPS Stock Monitor</h1>
            <p className="text-xs text-slate-400">正在检查会话与管理员权限...</p>
          </div>
        </div>
      </main>
    );
  }

  if (isForbidden) {
    return <ForbiddenPage />;
  }

  if (!isAuthenticated) {
    return <SignInPage />;
  }

  return <DashboardPage />;
}

export interface AppProps {
  fetchImpl?: typeof fetch;
}

export function App({ fetchImpl }: AppProps) {
  return (
    <AuthProvider fetchImpl={fetchImpl}>
      <AppShell />
    </AuthProvider>
  );
}

export default App;
