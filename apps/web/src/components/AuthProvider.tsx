'use client';

import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';
import { api } from '@/lib/api';
import type { ApiUser } from '@/lib/api';

type AuthContextValue = {
  user: ApiUser | null;
  loading: boolean;
  error: string | null;
  login: (email: string, password: string) => Promise<void>;
  loginWithDefcommToken: (accessToken: string) => Promise<void>;
  register: (name: string, email: string, phone: string, password: string) => Promise<void>;
  logout: () => Promise<void>;
};
const AuthContext = createContext<AuthContextValue | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<ApiUser | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const loadUser = useCallback(async () => {
    try {
      const result = await api.me();
      setUser(result.data);
    } catch {
      setUser(null);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    const handleSessionExpired = () => {
      setUser(null);
      setLoading(false);
    };
    window.addEventListener('defcomm:session-expired', handleSessionExpired);
    return () => window.removeEventListener('defcomm:session-expired', handleSessionExpired);
  }, []);

  useEffect(() => { void loadUser(); }, [loadUser]);

  const login = useCallback(async (email: string, password: string) => {
    setError(null);
    try { const result = await api.login({ email, password }); setUser(result.data.user); }
    catch (e) { const message = e instanceof Error ? e.message : 'Unable to sign in'; setError(message); throw e; }
  }, []);
  const loginWithDefcommToken = useCallback(async (accessToken: string) => {
    setError(null);
    try {
      const result = await api.loginWithDefcommToken(accessToken);
      setUser(result.data.user);
    } catch (e) {
      const message = e instanceof Error ? e.message : 'Unable to verify DefComm session';
      setError(message);
      throw e;
    }
  }, []);
  const register = useCallback(async (name: string, email: string, phone: string, password: string) => {
    setError(null);
    try {
      // Registration is owned by DefComm Identity. It may require upstream
      // phone/email verification, so do not invent a local logged-in session.
      await api.register({ name, email, phone, password });
      setUser(null);
    } catch (e) {
      const message = e instanceof Error ? e.message : 'Unable to create DefComm account';
      setError(message);
      throw e;
    }
  }, []);
  const logout = useCallback(async () => { try { await api.logout(); } finally { setUser(null); } }, []);
  const value = useMemo(() => ({ user, loading, error, login, loginWithDefcommToken, register, logout }), [user, loading, error, login, loginWithDefcommToken, register, logout]);
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth() {
  const value = useContext(AuthContext);
  if (!value) throw new Error('useAuth must be used inside AuthProvider');
  return value;
}
