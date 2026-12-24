# The IDE on the portal's cluster

`https://ide.stellarsecurityportal.com`, in its own namespace (`stellar-ide`) on the k3s cluster
that runs the Stellar Security Portal. Builds, tests and Scout don't run on this cluster: the
server sends them through an SSH tunnel to the build machine's Docker gate
([../build-machine](../build-machine)), so nothing here needs Docker, privileges or a large share
of the node. The dev deployment in [../k8s](../k8s) stays as it is.

| File | What it is | Who applies it |
|------|------------|----------------|
| `00-namespace.yaml` | Namespace (pod security: baseline enforced, restricted warned), quota, default container limits, and an account with the `admin` role in this namespace only | whoever runs the cluster, once |
| `secrets.template.yaml` | The three Secrets' keys, no values | created from files, never applied as is |
| `10-ide.yaml` | Server, egress proxy, tunnel, their Services, the stats volume and the Ingress | `apply.sh` |
| `20-network-policies.yaml` | Who may talk to whom | `apply.sh` (puts the build machine's address in) |
| `apply.sh <kubeconfig> <API server URL> [--apply]` | Checks the manifests and the namespace, dry run, then applies | |
| `verify.sh <kubeconfig> [url]` | Checks the running IDE end to end, works before the name resolves | |

## What the portal's cluster gives the IDE

- **At most 0.8 CPU and 832Mi of memory** (the quota, solver and probe pods included). The node
  also runs the portal and its database; the server needs about 380Mi, the proxy and the tunnel a
  few MiB each.
- **Nothing of the portal's is changed.** The Ingress names only `ide.stellarsecurityportal.com`,
  so Traefik can't send it traffic meant for the portal. The deploying account's `admin` role could
  make an Ingress for any host name (and ask the issuer for its certificate); `apply.sh` refuses
  manifests that name another host, but only an admission rule on the cluster would enforce it. The
  certificate comes from the cluster's own cert-manager issuer (`prod-letsencrypt-issuer`, HTTP-01
  through Traefik), as the portal's do.
- **Network:** the server reaches DNS, the egress proxy's port for the server and the tunnel. The
  egress proxy reaches HTTPS on public addresses, for the names on its list only (the AI provider,
  and the portal for sign-in). The tunnel reaches the build machine's SSH. Only Traefik reaches
  the server. The portal's name points at this node, where a connection to the node's address is
  handed to Traefik's pod inside the cluster, so the proxy's policy also allows Traefik's pods.

## Sign-in

The server sends people to the portal with `redirect_uri=https://ide.stellarsecurityportal.com/auth/callback`.
The portal must accept that exact URI. It does today; once the portal checks redirect URIs against
a list, that URI (and the dev IDE's, while it runs) must be on it. Sign-in can't be tried before the
name resolves: the portal sends the browser back to that name.

## Signing in from the portal

Somebody who is signed in to the portal can be signed in to the IDE as the same person without a
click, in the Dev Tools page and in full screen. It has two switches:

1. The portal's setting "Sign people in to the IDE from the portal" (Settings, Authentication), off by
   default. It takes effect within about 15 seconds, without a restart.
2. `PORTAL_AUTO_SIGN_IN` in `10-ide.yaml`. Changing it means `apply.sh`, which restarts the server and
   signs everybody out of the IDE.

**On: the portal's setting first, then the IDE.** With only the portal's setting on, nothing changes for
anybody. The other way round isn't harmless: with only the IDE's switch on, nobody is signed in by it, but
the IDE already follows the portal. Somebody who signed in to the IDE with the buttons is signed out of it
when they are signed in to the portal as somebody else, or sign out there.

**Off: the IDE first (`off`, `apply.sh`), then the portal's setting.** If it has to stop at once, turn the
portal's setting off first: from then on nobody is signed in from the portal, and people who were are
signed out of the IDE within an hour. Then set the IDE's switch to `off` as well, for the reason above.

When somebody signs out of the portal, or somebody else signs in there, the IDE forgets the old person at
once, and ends their session on the server as soon as it can reach it. For that the portal's hidden page
(`/ide-signin.html`) has to be loaded in the IDE. If it can't be, the IDE doesn't hear of the change, and
the old session ends by itself at most an hour after it was last confirmed.

## Steps

1. Whoever runs the cluster applies `00-namespace.yaml`, and gives us a kubeconfig for the
   `stellar-ide-deployer` account (or applies the rest themselves with the same scripts).
2. Find the node's outbound address from a pod in the namespace (before the policies exist, a
   one-off pod can ask any "what is my address" service) and add it to the build machine's SSH
   allowlist, beside the addresses already there.
3. Create the three Secrets (`secrets.template.yaml`).
4. `deploy/portal/apply.sh <kubeconfig> <API server URL>` (a dry run), then the same with `--apply`.
5. `deploy/portal/verify.sh <kubeconfig>`: everything passes, and the certificate is noted as not
   yet issued.
6. Add the DNS record `ide` A `<the node's address>`. cert-manager issues the certificate on its
   own within minutes (it checks the name itself before it asks Let's Encrypt, so no attempt is
   wasted while the name doesn't resolve). Run `verify.sh` again: the certificate now passes.
7. Sign in once in a browser, run a build, a test and Scout, sign out.

## The way back

`kubectl delete namespace stellar-ide` removes everything above (the usage counts with it); the
build machine's SSH allowlist loses the node's address; the DNS record `ide` is removed, and so is
the IDE's redirect URI from the portal's list, once it has one. Nothing else of the portal's changes
in either direction. The dev IDE in [../k8s](../k8s) keeps working throughout, so people can be sent
back there at any time.
