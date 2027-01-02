import type { AppSettings } from '../../api/schema'
import { Check } from '../../ui/fields'

/** For an app that speaks HTTP/2 without TLS, as gRPC servers do. */
export function Grpc({ settings }: { settings: Partial<AppSettings> }) {
  return (
    <Check
      label="The app speaks gRPC"
      name="grpc"
      defaultChecked={settings.grpc ?? false}
      hint="Visitors reach it over HTTPS, and Podnest passes everything on in HTTP/2 without TLS. A normal website does not work with this. It counts from the next deploy, and the app can have only one copy. It does not work through a Cloudflare Tunnel."
    />
  )
}
