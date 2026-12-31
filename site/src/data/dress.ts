// The color a service wears: that of its product, or one of the pods' own.
import * as icons from 'simple-icons';
import type { Service } from './services';
import { colors } from './pods';

const light = (hex: string) => [0, 2, 4].reduce((sum, at, i) => sum + (parseInt(hex.slice(at, at + 2), 16) / 255) ** 2.2 * [0.2126, 0.7152, 0.0722][i], 0);

export function dress(service: Service | undefined, n: number) {
  const icon = service?.mark ? (icons as unknown as Record<string, { hex: string; path: string }>)[service.mark] : undefined;
  if (!icon) return { tone: `var(--pod-${colors[n % colors.length]})`, ink: 'none', path: '' };
  // A black product would be lost in a dark cabinet, so it wears white.
  const bright = light(icon.hex);
  return bright < 0.045 ? { tone: '#ececec', ink: `#${icon.hex}`, path: icon.path } : { tone: `#${icon.hex}`, ink: bright > 0.4 ? '#0d0d0d' : '#fff', path: icon.path };
}
