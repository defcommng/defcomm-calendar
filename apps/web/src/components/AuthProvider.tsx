'use client';

import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';
import { api, ApiUser } from '@/lib/api';

type AuthContextValue = {
  user: ApiUser | null;
  loading: boolean;
  error: string | null;
  login: (email: string, password: string) => Promise<void>;
  register: (name: string, email: string, password: string) => Promise<void>;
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
  const register = useCallback(async (name: string, email: string, password: string) => {
    setError(null);
    try { const result = await api.register({ name, email, password }); setUser(result.data.user); }
    catch (e) { const message = e instanceof Error ? e.message : 'Unable to create account'; setError(message); throw e; }
  }, []);
  const logout = useCallback(async () => { try { await api.logout(); } finally { setUser(null); } }, []);
  const value = useMemo(() => ({ user, loading, error, login, register, logout }), [user, loading, error, login, register, logout]);
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth() {
  const value = useContext(AuthContext);
  if (!value) throw new Error('useAuth must be used inside AuthProvider');
  return value;
}
