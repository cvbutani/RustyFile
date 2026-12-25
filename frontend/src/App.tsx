import { lazy, Suspense } from 'react'
import { BrowserRouter, Routes, Route, Navigate } from 'react-router'
import { AuthProvider } from './hooks/useAuth'
import { useAuth } from './hooks/auth-context'
import ErrorBoundary from './components/ErrorBoundary'
import LoginPage from './pages/LoginPage'
import Layout from './components/Layout'
import Loading from './components/Loading'

const BrowserPage = lazy(() => import('./pages/BrowserPage'))
const EditorPage = lazy(() => import('./pages/EditorPage'))
const PlayerPage = lazy(() => import('./pages/PlayerPage'))
const PreviewPage = lazy(() => import('./pages/PreviewPage'))
const SettingsPage = lazy(() => import('./pages/SettingsPage'))
const TrashPage = lazy(() => import('./pages/TrashPage'))
const FavoritesPage = lazy(() => import('./pages/FavoritesPage'))
const RecentPage = lazy(() => import('./pages/RecentPage'))
const ActivityPage = lazy(() => import('./pages/ActivityPage'))
const SharesPage = lazy(() => import('./pages/SharesPage'))
const SharePage = lazy(() => import('./pages/SharePage'))


function RequireAuth({ children }: { children: React.ReactNode }) {
  const { user, loading } = useAuth()
  if (loading) return <LoadingScreen />
  if (!user) return <Navigate to="/login" replace />
  return children
}

function LoadingScreen() {
  return (
    <div className="flex h-screen items-center justify-center">
      <Loading />
    </div>
  )
}

export default function App() {
  return (
    <ErrorBoundary>
      <BrowserRouter>
        <Routes>
          {/* A share link is opened without an account, outside the session. */}
          <Route path="/s/:token" element={<Suspense fallback={<LoadingScreen />}><SharePage /></Suspense>} />
          <Route
            path="*"
            element={
              <AuthProvider>
                <AppRoutes />
              </AuthProvider>
            }
          />
        </Routes>
      </BrowserRouter>
    </ErrorBoundary>
  )
}

function AppRoutes() {
  const { setupRequired, loading } = useAuth()

  if (loading) return <LoadingScreen />

  return (
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route
        element={
          <RequireAuth>
            <Layout />
          </RequireAuth>
        }
      >
        <Route path="/browse/*" element={<Suspense fallback={<LoadingScreen />}><BrowserPage /></Suspense>} />
        <Route path="/edit/*" element={<Suspense fallback={<LoadingScreen />}><EditorPage /></Suspense>} />
        <Route path="/play/*" element={<Suspense fallback={<LoadingScreen />}><PlayerPage /></Suspense>} />
        <Route path="/preview/*" element={<Suspense fallback={<LoadingScreen />}><PreviewPage /></Suspense>} />
        <Route path="/settings" element={<Suspense fallback={<LoadingScreen />}><SettingsPage /></Suspense>} />
        <Route path="/trash" element={<Suspense fallback={<LoadingScreen />}><TrashPage /></Suspense>} />
        <Route path="/favorites" element={<Suspense fallback={<LoadingScreen />}><FavoritesPage /></Suspense>} />
        <Route path="/recent" element={<Suspense fallback={<LoadingScreen />}><RecentPage /></Suspense>} />
        <Route path="/activity" element={<Suspense fallback={<LoadingScreen />}><ActivityPage /></Suspense>} />
        <Route path="/shares" element={<Suspense fallback={<LoadingScreen />}><SharesPage /></Suspense>} />
        <Route
          path="/stash/*"
          element={
            <div className="flex-1 flex items-center justify-center font-display font-semibold text-[30px] text-ink-2">
              Stash is coming soon
            </div>
          }
        />
      </Route>
      <Route
        path="*"
        element={
          <Navigate to={setupRequired ? '/login' : '/browse'} replace />
        }
      />
    </Routes>
  )
}
