// D29-3: Zero OS-native select controls anywhere in the app.
// Custom OKLCH portal listbox with full keyboard navigation (ArrowUp/Down/Home/End/Enter/Space/Escape),
// viewport-clamped positioning, optional brand icons/badges, AND seamless support for both declarative
// `options` prop and legacy `<option>` children + programmatic `.value` / `change` event dispatch in tests.
import * as React from 'react'
import { createPortal } from 'react-dom'
import { Check, ChevronDown } from 'lucide-react'
import { cn } from '@/lib/utils'
import { fieldShell } from '@/components/ui/input'
import { ProviderIcon } from '@/components/ProviderIcon'

export interface StyledSelectOption {
  value: string
  label: string
  brandKey?: string
  badge?: string
  hint?: string
  disabled?: boolean
}

export interface StyledSelectProps
  extends Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, 'onChange' | 'value'> {
  value?: string
  options?: StyledSelectOption[]
  onValueChange?: (value: string) => void
  /** Optional change event callback compatible with controlled inputs. */
  onChange?: (event: { target: { value: string }; currentTarget: { value: string } }) => void
  placeholder?: string
  size?: 'xs' | 'sm' | 'md'
  variant?: 'field' | 'surface'
  align?: 'left' | 'right'
  menuClassName?: string
  children?: React.ReactNode
}

interface MenuCoords {
  left: number
  top?: number
  bottom?: number
  minWidth: number
  maxWidth: number
  maxHeight: number
}

function parseOptionsFromChildren(children: React.ReactNode): StyledSelectOption[] {
  const out: StyledSelectOption[] = []
  React.Children.forEach(children, (child) => {
    if (!React.isValidElement(child)) return
    const props = child.props as {
      value?: string | number
      disabled?: boolean
      children?: React.ReactNode
    }
    if (child.type === 'option') {
      const label =
        typeof props.children === 'string' || typeof props.children === 'number'
          ? String(props.children)
          : Array.isArray(props.children)
            ? props.children.map((c) => (typeof c === 'string' || typeof c === 'number' ? String(c) : '')).join('')
            : String(props.value ?? '')
      out.push({
        value: String(props.value ?? label),
        label,
        disabled: Boolean(props.disabled),
      })
    } else if (props.children) {
      out.push(...parseOptionsFromChildren(props.children))
    }
  })
  return out
}

export function StyledSelect({
  value = '',
  options: explicitOptions,
  onValueChange,
  onChange,
  placeholder = '',
  size = 'md',
  variant = 'field',
  align = 'left',
  className,
  menuClassName,
  disabled = false,
  children,
  ...rest
}: StyledSelectProps) {
  const options = React.useMemo(
    () => (explicitOptions && explicitOptions.length > 0 ? explicitOptions : parseOptionsFromChildren(children)),
    [explicitOptions, children],
  )
  const [open, setOpen] = React.useState(false)
  const [activeIdx, setActiveIdx] = React.useState(-1)
  const [coords, setCoords] = React.useState<MenuCoords | null>(null)
  const triggerRef = React.useRef<HTMLButtonElement | null>(null)
  const menuRef = React.useRef<HTMLDivElement | null>(null)
  const optionRefs = React.useRef<Array<HTMLButtonElement | null>>([])
  const pointerHandledRef = React.useRef(false)
  const listboxId = React.useId()

  const emitChange = React.useCallback(
    (nextVal: string) => {
      onValueChange?.(nextVal)
      onChange?.({ target: { value: nextVal }, currentTarget: { value: nextVal } })
    },
    [onValueChange, onChange],
  )

  // Keep DOM `.value` synchronized and support programmatic `el.value = ...; el.dispatchEvent(new Event('change'))`
  React.useEffect(() => {
    const el = triggerRef.current as (HTMLButtonElement & { value?: string }) | null
    if (!el) return
    el.value = value
    const onNativeChange = () => {
      const nextVal = String(el.value ?? '')
      if (nextVal !== value) {
        emitChange(nextVal)
      }
    }
    el.addEventListener('change', onNativeChange)
    return () => el.removeEventListener('change', onNativeChange)
  }, [value, emitChange])

  const selectedOption = options.find((opt) => opt.value === value) ?? null

  const findNextEnabled = React.useCallback(
    (start: number, step: 1 | -1) => {
      if (options.length === 0) return -1
      let idx = start
      for (let i = 0; i < options.length; i += 1) {
        idx = (idx + step + options.length) % options.length
        if (!options[idx]?.disabled) return idx
      }
      return -1
    },
    [options],
  )

  const findEdgeEnabled = React.useCallback(
    (fromStart: boolean) => {
      if (fromStart) return options.findIndex((o) => !o.disabled)
      for (let i = options.length - 1; i >= 0; i -= 1) {
        if (!options[i]?.disabled) return i
      }
      return -1
    },
    [options],
  )

  const computeCoords = React.useCallback(() => {
    const el = triggerRef.current
    if (!el || typeof window === 'undefined') return
    const rect = el.getBoundingClientRect()
    const margin = 8
    const gap = 6
    const vw = window.innerWidth
    const vh = window.innerHeight
    const spaceBelow = vh - rect.bottom - margin - gap
    const spaceAbove = rect.top - margin - gap
    const estimatedHeight = Math.min(260, options.length * 34 + 12)
    const openUp = spaceBelow < Math.min(estimatedHeight, 200) && spaceAbove > spaceBelow
    const availableHeight = openUp ? spaceAbove : spaceBelow
    const maxHeight = Math.max(120, Math.min(280, availableHeight))
    const maxWidth = Math.min(360, vw - margin * 2)
    const minWidth = Math.min(Math.max(rect.width, 160), maxWidth)
    let left = align === 'right' ? rect.right - minWidth : rect.left
    left = Math.max(margin, Math.min(left, vw - minWidth - margin))
    setCoords({
      left,
      top: openUp ? undefined : rect.bottom + gap,
      bottom: openUp ? vh - rect.top + gap : undefined,
      minWidth,
      maxWidth,
      maxHeight,
    })
  }, [align, options.length])

  const openMenu = React.useCallback(() => {
    if (disabled || options.length === 0) return
    pointerHandledRef.current = false
    const selectedIndex = options.findIndex((o) => o.value === value && !o.disabled)
    setActiveIdx(selectedIndex >= 0 ? selectedIndex : findEdgeEnabled(true))
    computeCoords()
    setOpen(true)
  }, [disabled, options, value, findEdgeEnabled, computeCoords])

  const closeMenu = React.useCallback((returnFocus = false) => {
    setOpen(false)
    if (returnFocus) {
      window.requestAnimationFrame(() => triggerRef.current?.focus())
    }
  }, [])

  const selectOption = React.useCallback(
    (opt: StyledSelectOption) => {
      if (opt.disabled) return
      emitChange(opt.value)
      closeMenu(true)
    },
    [emitChange, closeMenu],
  )

  React.useLayoutEffect(() => {
    if (!open) return
    computeCoords()
  }, [open, computeCoords])

  React.useEffect(() => {
    if (!open) return
    const onPointerDown = (e: Event) => {
      const target = e.target as Node
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return
      closeMenu(false)
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        e.stopImmediatePropagation()
        closeMenu(true)
      } else if (e.key === 'ArrowDown') {
        e.preventDefault()
        setActiveIdx((cur) => findNextEnabled(cur < 0 ? -1 : cur, 1))
      } else if (e.key === 'ArrowUp') {
        e.preventDefault()
        setActiveIdx((cur) => findNextEnabled(cur < 0 ? 0 : cur, -1))
      } else if (e.key === 'Home') {
        e.preventDefault()
        setActiveIdx(findEdgeEnabled(true))
      } else if (e.key === 'End') {
        e.preventDefault()
        setActiveIdx(findEdgeEnabled(false))
      } else if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault()
        if (activeIdx >= 0 && options[activeIdx] && !options[activeIdx].disabled) {
          selectOption(options[activeIdx])
        }
      } else if (e.key === 'Tab') {
        closeMenu(false)
      }
    }
    const onScrollOrResize = (e: Event) => {
      if (e.type === 'scroll' && menuRef.current?.contains(e.target as Node)) return
      computeCoords()
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('mousedown', onPointerDown)
    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('resize', onScrollOrResize)
    window.addEventListener('scroll', onScrollOrResize, true)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('mousedown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('resize', onScrollOrResize)
      window.removeEventListener('scroll', onScrollOrResize, true)
    }
  }, [open, activeIdx, options, closeMenu, findNextEnabled, findEdgeEnabled, selectOption, computeCoords])

  React.useEffect(() => {
    if (!open || activeIdx < 0) return
    optionRefs.current[activeIdx]?.scrollIntoView({ block: 'nearest' })
  }, [open, activeIdx])

  const sizeClass =
    size === 'xs'
      ? 'h-6 px-2 text-[11px] rounded-[6px]'
      : size === 'sm'
        ? 'h-7 px-2.5 text-[12px] rounded-[7px]'
        : 'h-[34px] px-2.5 text-[12.5px] rounded-[var(--r-sm)]'

  const variantClass =
    variant === 'surface'
      ? 'bg-surface text-ink shadow-[var(--shadow-btn)] hover:bg-hover'
      : cn(fieldShell, 'text-ink')

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        data-slot="styled-select"
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-controls={open ? listboxId : undefined}
        disabled={disabled}
        onClick={() => (open ? closeMenu(false) : openMenu())}
        onKeyDown={(e) => {
          if (open) return
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Enter' || e.key === ' ') {
            e.preventDefault()
            openMenu()
          }
        }}
        className={cn(
          'hx-focus inline-flex min-w-0 cursor-pointer items-center justify-between gap-2 text-left transition-colors disabled:cursor-default disabled:opacity-45',
          sizeClass,
          variantClass,
          className,
        )}
        {...rest}
      >
        <span className="flex min-w-0 flex-1 items-center gap-1.5">
          {selectedOption?.brandKey && <ProviderIcon iconKey={selectedOption.brandKey} size={16} />}
          <span className={cn('min-w-0 flex-1 truncate', !selectedOption && 'text-ink-3')}>
            {selectedOption?.label ?? placeholder}
          </span>
        </span>
        <ChevronDown
          aria-hidden
          strokeWidth={1.75}
          className={cn('size-3.5 shrink-0 text-ink-3 transition-transform duration-150', open && 'rotate-180')}
        />
      </button>

      {open &&
        coords &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={menuRef}
            id={listboxId}
            role="listbox"
            data-slot="styled-select-menu"
            style={{
              position: 'fixed',
              left: coords.left,
              top: coords.top,
              bottom: coords.bottom,
              minWidth: coords.minWidth,
              maxWidth: coords.maxWidth,
              maxHeight: coords.maxHeight,
            }}
            className={cn(
              'hx-reveal pointer-events-auto z-[90] overflow-y-auto rounded-[var(--r-card)] bg-surface p-1 text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line',
              menuClassName,
            )}
          >
            {options.map((opt, idx) => {
              const isSelected = opt.value === value
              const isActive = idx === activeIdx
              return (
                <button
                  key={opt.value}
                  ref={(node) => {
                    optionRefs.current[idx] = node
                  }}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  disabled={opt.disabled}
                  onMouseEnter={() => {
                    if (!opt.disabled) setActiveIdx(idx)
                  }}
                  onPointerDown={(e) => {
                    e.preventDefault()
                    e.stopPropagation()
                    pointerHandledRef.current = true
                    selectOption(opt)
                  }}
                  onMouseDown={(e) => {
                    e.preventDefault()
                    e.stopPropagation()
                    if (pointerHandledRef.current) {
                      pointerHandledRef.current = false
                      return
                    }
                    selectOption(opt)
                  }}
                  className={cn(
                    'flex w-full min-w-0 cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2.5 py-1.5 text-left text-[12px] transition-colors disabled:cursor-default disabled:opacity-45',
                    isActive
                      ? 'bg-hover-2 text-ink'
                      : isSelected
                        ? 'bg-hover text-ink'
                        : 'text-ink-2 hover:bg-hover hover:text-ink',
                  )}
                >
                  <span className="flex min-w-0 flex-1 items-center gap-2">
                    {opt.brandKey && <ProviderIcon iconKey={opt.brandKey} size={16} />}
                    <span className="min-w-0 flex-1">
                      <span className={cn('block truncate', isSelected ? 'font-medium text-ink' : 'text-ink')}>
                        {opt.label}
                      </span>
                      {opt.hint && <span className="block truncate text-[10.5px] text-ink-3">{opt.hint}</span>}
                    </span>
                  </span>
                  <span className="flex shrink-0 items-center gap-1.5">
                    {opt.badge && (
                      <span className="rounded bg-inset px-1.5 py-0.5 font-mono text-[10px] text-ink-3">
                        {opt.badge}
                      </span>
                    )}
                    <Check
                      aria-hidden
                      className={cn('size-3.5 text-accent-ink', isSelected ? 'opacity-100' : 'opacity-0')}
                    />
                  </span>
                </button>
              )
            })}
          </div>,
          document.body,
        )}
    </>
  )
}
