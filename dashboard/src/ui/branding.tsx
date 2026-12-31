import { useEffect } from 'react'
import ownLogo from '../../design/logo/logo-white.svg'
import { api } from '../api/client'

/** The own name, logo and colors of this install. Works without signing in. */
export function useBranding() {
  // It almost never changes. Saving the settings reads it again.
  const { data } = api.useQuery('get', '/branding', {}, { staleTime: Infinity })
  return { name: data?.name || 'Podnest', logo: data?.logo, colors: data?.colors }
}

/** The colors that may be changed. The status colors must stay as they are. */
const COLORS = ['button', 'button_text', 'focus']

/** Puts the own colors in place of those in `design/tokens.css`. `main.tsx` draws it once. */
export function OwnColors() {
  const { colors } = useBranding()
  useEffect(() => {
    const { style } = document.documentElement
    for (const name of COLORS) {
      const token = `--${name.replace('_', '-')}`
      const color = colors?.[name]
      if (color) style.setProperty(token, color)
      else style.removeProperty(token)
    }
  }, [colors])
  return null
}

/** The own logo, or else the own name, or else Podnest's logo. */
export function Logo({ className }: { className: string }) {
  const { name, logo } = useBranding()
  if (logo)
    return <img src={logo} alt={name} className={`${className} max-w-full object-contain`} />
  if (name !== 'Podnest') return <span className="text-lg font-medium break-words">{name}</span>
  return <img src={ownLogo} alt="Podnest" className={className} />
}

/** The title of the browser tab. */
export function useTitle(title: string) {
  const { name } = useBranding()
  useEffect(() => {
    document.title = `${title} · ${name}`
  }, [title, name])
}
