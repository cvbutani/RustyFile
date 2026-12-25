import { Component, type ReactNode } from 'react'
import { primaryButton } from '../lib/ui'

interface Props {
  children: ReactNode
}

interface State {
  hasError: boolean
  error: Error | null
}

export default class ErrorBoundary extends Component<Props, State> {
  constructor(props: Props) {
    super(props)
    this.state = { hasError: false, error: null }
  }

  static getDerivedStateFromError(error: Error) {
    return { hasError: true, error }
  }

  componentDidCatch(error: Error, info: React.ErrorInfo) {
    if (import.meta.env.DEV) {
      console.error('ErrorBoundary caught:', error, info.componentStack)
    }
  }

  render() {
    if (this.state.hasError) {
      return (
        <div className="flex items-center justify-center min-h-screen px-4">
          <div role="alert" className="text-center max-w-md">
            <h1 className="font-display font-semibold text-[30px] leading-tight text-ink mb-3">
              Something went wrong
            </h1>
            <p className="text-ink-2 text-[15px] mb-6">
              {this.state.error?.message || 'An unexpected error occurred'}
            </p>
            <button onClick={() => window.location.reload()} className={primaryButton}>
              Reload
            </button>
          </div>
        </div>
      )
    }

    return this.props.children
  }
}
