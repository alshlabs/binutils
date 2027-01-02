// From `libs/rx.ts` of spark, without its reactive state and view models

import { createContext, h, render, useContext, useEffect, useReducer } from '/vendor/htm-preact.js'

function matchRoute(routes, pathname) {
  for (const { pattern, handler } of routes) {
    const match = pattern.exec({ pathname })
    if (!match) continue

    const params = {}
    for (const [key, value] of Object.entries(match.pathname.groups)) {
      if (value !== undefined) params[key] = value
    }
    return { handler, params }
  }
  return null
}

/**
 * Matches the URL's path against the page routes. Named outlets are independent routes in brackets
 * at the end of the path, separated by `//`:
 *
 *   /chat/42(settings/account//sidebar:help)
 *
 * A route without a name belongs to the default outlet. Brackets have no special meaning until an
 * outlet is registered.
 */
export class Router {
  #routes = []
  // By name: `{ routes, onClose, current }`, where `current` is the outlet's route in the URL
  #outlets = new Map()
  #defaultOutlet
  #currentPage

  path(pattern, handler) {
    this.#routes.push({ pattern: new URLPattern({ pathname: pattern }), handler })
  }

  /** `onClose` runs when the outlet leaves the URL or its route is unknown. */
  outlet(name, options) {
    const routes = []
    this.#outlets.set(name, { routes, onClose: options.onClose })
    if (options.default) this.#defaultOutlet = name

    return {
      path: (pattern, handler) => {
        routes.push({ pattern: new URLPattern({ pathname: pattern }), handler })
      },
    }
  }

  /**
   * The current URL with the given outlets changed; `null` closes one. Routes must already be
   * URL-encoded, including any brackets.
   */
  href(outlets) {
    const { page, outlets: open } = this.#parse(location.pathname)
    for (const [name, route] of Object.entries(outlets)) {
      if (route === null) open.delete(name)
      else open.set(name, route.replace(/^\//, ''))
    }

    const group = [...open]
      .map(([name, route]) => (name === this.#defaultOutlet ? route : `${name}:${route}`))
      .join('//')
    return page + (group && `(${group})`) + location.search + location.hash
  }

  #parse(pathname) {
    const outlets = new Map()
    const match = this.#outlets.size ? /^(.*)\(([^()]*)\)$/.exec(pathname) : null
    if (!match) return { page: pathname, outlets }

    for (const part of match[2].split('//')) {
      const named = /^([\w-]+):(.*)$/.exec(part)
      const name = named ? named[1] : this.#defaultOutlet
      const route = named ? named[2] : part
      if (name && route) outlets.set(name, route)
    }
    return { page: match[1], outlets }
  }

  #resolve(href) {
    const url = new URL(href)
    const { page, outlets } = this.#parse(url.pathname)
    const pageMatch = matchRoute(this.#routes, page)
    if (!pageMatch) return null

    const changed = [...this.#outlets].filter(([name, outlet]) => outlet.current !== outlets.get(name))
    // Navigating to the same URL runs the page's handler again
    const currentPage = page + url.search
    const outletsOnly = currentPage === this.#currentPage && changed.length > 0

    const run = () => {
      const running = []

      if (!outletsOnly) {
        this.#currentPage = currentPage
        // Path params win over the query
        running.push(pageMatch.handler({ ...Object.fromEntries(url.searchParams), ...pageMatch.params }))
      }

      for (const [name, outlet] of changed) {
        outlet.current = outlets.get(name)
        const match = outlet.current !== undefined ? matchRoute(outlet.routes, `/${outlet.current}`) : null
        running.push(match ? match.handler(match.params) : outlet.onClose())
      }
      return Promise.all(running)
    }
    return { outletsOnly, run }
  }

  bootstrap() {
    const controller = new AbortController()

    navigation.addEventListener('navigate', (event) => {
      if (
        !event.canIntercept
        || event.navigationType === 'reload'
        || event.hashChange
        || event.downloadRequest !== null
      ) return

      const route = this.#resolve(event.destination.url)
      if (!route) return

      // The page stays as it is when only an outlet changes
      const reset = route.outletsOnly ? 'manual' : 'after-transition'
      event.intercept({
        focusReset: reset,
        scroll: reset,
        handler: async () => {
          // An effect can navigate while its component renders, and Preact can't render inside that
          await null
          await route.run()
        },
      })
    }, { signal: controller.signal })

    this.#resolve(location.href)?.run()

    return { disconnect: () => controller.abort() }
  }
}

const InjectContext = createContext(null)
const ROUTER_PARAMS = Symbol('ROUTER_PARAMS')

/** An element with its own app and route params. */
class MountPoint {
  #root
  #provided

  constructor(root, provided) {
    if (!root) throw new Error('Cannot find root element')
    this.#root = root
    this.#provided = new Map(provided)
    this.#provided.set(ROUTER_PARAMS, {})
  }

  #mount = (component) => {
    render(h(InjectContext.Provider, { value: this.#provided }, component && h(component)), this.#root)
  }

  unmount = () => this.#mount(null)

  provide(key, value) {
    this.#provided.set(key, value)
  }

  provided() {
    return this.#provided
  }

  handle(handler) {
    return (params) => {
      this.#provided.set(ROUTER_PARAMS, params)
      return handler({ mount: this.#mount, unmount: this.unmount, params })
    }
  }
}

/** Mounts a component for the page's route, and one for the route of each outlet. */
export class PreactRouter {
  #router = new Router()
  #page

  constructor({ root }) {
    this.#page = new MountPoint(root)
    this.#page.provide(PreactRouter, this)
  }

  path(path, handler) {
    this.#router.path(path, this.#page.handle(handler))
  }

  /**
   * Adds a named mount point with its own routes, available on every page. `default` gives it the
   * route without a name: `/chat/42(settings)`.
   */
  outlet(name, options) {
    const mountPoint = new MountPoint(options.root, this.#page.provided())
    const outlet = this.#router.outlet(name, { default: options.default, onClose: mountPoint.unmount })
    return { path: (path, handler) => outlet.path(path, mountPoint.handle(handler)) }
  }

  /** The params of the page, also for the components in an outlet. */
  get params() {
    return this.#page.provided().get(ROUTER_PARAMS)
  }

  /** The current URL with some outlets changed; `null` closes one. */
  href(outlets) {
    return this.#router.href(outlets)
  }

  /** Closes an outlet: goes back to the page it was opened from, if there is one. */
  closeOutlet(name) {
    const url = new URL(this.href({ [name]: null }), location.href)
    const index = navigation.currentEntry?.index ?? 0
    if (navigation.entries()[index - 1]?.url === url.href) {
      navigation.back()
    } else {
      navigation.navigate(url.href, { history: 'replace' })
    }
  }

  bootstrap() {
    return this.#router.bootstrap()
  }
}

export function useRouteParams() {
  return useContext(InjectContext).get(ROUTER_PARAMS)
}

/** The router. Renders again when the URL changes, so that `href` stays current. */
export function useRouter() {
  const [, forceUpdate] = useReducer(() => ({}), {})

  useEffect(() => {
    navigation.addEventListener('currententrychange', forceUpdate)
    return () => navigation.removeEventListener('currententrychange', forceUpdate)
  }, [])

  return useContext(InjectContext).get(PreactRouter)
}
