import * as React from "react"
import { Dialog as DialogPrimitive } from "@base-ui/react/dialog"

import { cn } from "@/shared/lib/utils"
import { Button } from "@/components/ui/button"
import { PopupPortalContainerContext, usePopupPortalContainer } from "@/components/ui/popup-portal"
import {
  overlayDialogZClass,
  overlayScrimClass,
  overlaySizeClass,
  overlaySurfaceClass,
  overlayTitleClass,
  overlayViewportHeightClass,
  overlayViewportWidthClass,
  type OverlaySize,
} from "@/components/ui/overlayStyles"
import { XIcon } from "lucide-react"

function Dialog({ ...props }: DialogPrimitive.Root.Props) {
  return <DialogPrimitive.Root data-slot="dialog" {...props} />
}

function DialogTrigger({ ...props }: DialogPrimitive.Trigger.Props) {
  return <DialogPrimitive.Trigger data-slot="dialog-trigger" {...props} />
}

function DialogPortal({ ...props }: DialogPrimitive.Portal.Props) {
  return <DialogPrimitive.Portal data-slot="dialog-portal" {...props} />
}

function DialogClose({ ...props }: DialogPrimitive.Close.Props) {
  return <DialogPrimitive.Close data-slot="dialog-close" {...props} />
}

function DialogOverlay({
  className,
  ...props
}: DialogPrimitive.Backdrop.Props) {
  return (
    <DialogPrimitive.Backdrop
      data-slot="dialog-overlay"
      className={cn(
        "isolate duration-100 supports-backdrop-filter:backdrop-blur-xs data-open:animate-in data-open:fade-in-0 data-closed:animate-out data-closed:fade-out-0",
        overlayScrimClass,
        overlayDialogZClass,
        className
      )}
      {...props}
    />
  )
}

function DialogContent({
  className,
  children,
  showCloseButton = true,
  variant = "centered",
  size = "compact",
  ...props
}: DialogPrimitive.Popup.Props & {
  showCloseButton?: boolean
  /**
   * `centered` is the product's dialog. `fullscreen` is an App operation
   * depth (issue 3089): the whole viewport, one page, no surrounding scrim
   * gap. `sheet` is a full-width surface anchored to the bottom edge. All are
   * arrangements of the same primitive, so focus containment, Escape and
   * dismissal stay owned here rather than in a second overlay.
   */
  variant?: "centered" | "fullscreen" | "sheet"
  /**
   * The semantic width role of a centered overlay (issue 3142). Consumers pick the
   * role; the token decides the pixels. `fullscreen` and `sheet` ignore it.
   */
  size?: OverlaySize
}) {
  const [popupHost, setPopupHost] = React.useState<HTMLDivElement | null>(null);
  // The host replaces the outer Experience container for popups opened from
  // inside the modal, so it must state the same scope. The primitive still
  // learns only a DOM attribute value; it does not interpret "app".
  const inheritedScope = usePopupPortalContainer()?.getAttribute("data-experience") ?? undefined;
  // Three-zone anatomy (issue 3298): the surface is a non-scrolling flex
  // column. Header and Footer are opaque, full-width bands; DialogBody is the
  // only primary vertical scroll owner. A short dialog still sizes to its
  // content because no zone has an explicit height.
  const arrangement =
    variant === "centered"
      ? cn(
          "fixed top-1/2 left-1/2 flex -translate-x-1/2 -translate-y-1/2 flex-col gap-0 overflow-hidden p-0 text-sm duration-100 outline-none data-open:animate-in data-open:fade-in-0 data-open:zoom-in-95 data-closed:animate-out data-closed:fade-out-0 data-closed:zoom-out-95",
          overlayDialogZClass,
          overlaySurfaceClass,
          overlaySizeClass(size)
        )
      : variant === "fullscreen"
        ? "fixed inset-0 z-[var(--nession-overlay-dialog-z)] flex h-dvh max-h-dvh w-full flex-col gap-0 overflow-hidden rounded-none bg-background p-0 text-sm text-foreground outline-none data-open:animate-in data-open:fade-in-0 data-closed:animate-out data-closed:fade-out-0"
        : "fixed bottom-0 left-0 top-auto z-[var(--nession-overlay-dialog-z)] flex max-h-[calc(var(--nession-overlay-viewport-max-height)*0.85)] w-full max-w-none translate-x-0 translate-y-0 flex-col gap-0 overflow-hidden rounded-b-none rounded-t-[var(--nession-radius-surface)] border-b-0 bg-popover p-0 text-sm text-popover-foreground outline-none data-open:animate-in data-open:slide-in-from-bottom-4 data-closed:animate-out data-closed:slide-out-to-bottom-4";
  return (
    <DialogPortal>
      <DialogOverlay />
      <DialogPrimitive.Popup
        data-slot="dialog-content"
        data-size={size}
        className={cn(
          arrangement,
          className,
          variant === "centered" && overlayViewportWidthClass,
          variant === "centered" && overlayViewportHeightClass
        )}
        {...props}
      >
        <PopupPortalContainerContext.Provider value={popupHost}>
          {children}
          {/*
            Anchored layers opened from inside a modal mount here rather than
            into the Experience's body-level container. The host is inside the
            dialog's floating tree, so base-ui's outside-content hiding, the
            focus trap and the Experience scope all apply to the popup; a
            body-level sibling would be aria-hidden and outside the trap.
            `contents` keeps the empty host out of the dialog's layout.
          */}
          <div
            ref={setPopupHost}
            data-slot="dialog-popup-portal"
            data-experience={inheritedScope}
            className="contents"
          />
        </PopupPortalContainerContext.Provider>
        {showCloseButton && (
          <DialogPrimitive.Close
            data-slot="dialog-close"
            render={
              <Button
                variant="ghost"
                className="absolute top-[var(--nession-shell-space-2)] right-[var(--nession-shell-space-2)] z-20"
                size="icon-sm"
              />
            }
          >
            <XIcon
            />
            <span className="sr-only">Close</span>
          </DialogPrimitive.Close>
        )}
      </DialogPrimitive.Popup>
    </DialogPortal>
  )
}

function DialogHeader({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="dialog-header"
      className={cn(
        "flex shrink-0 flex-col gap-[var(--nession-shell-space-2)] border-b bg-popover px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-3)] pr-[calc(var(--nession-shell-space-4)*3)]",
        className
      )}
      {...props}
    />
  )
}

/**
 * Keeps the flex-scroll chain intact when a form wraps `DialogBody` +
 * `DialogFooter` inside `DialogContent` (one form owner, submit in the footer).
 */
function DialogForm({ className, ...props }: React.ComponentProps<"form">) {
  return (
    <form
      data-slot="dialog-form"
      className={cn("flex min-h-0 flex-1 flex-col overflow-hidden", className)}
      {...props}
    />
  )
}

/**
 * The subtree's only primary vertical scroll owner.
 *
 * A form may wrap `DialogBody` + `DialogFooter` (one form owner, submit in the
 * footer); the form is then the flex column and this body fills its available
 * space. Without a form, `DialogContent` itself is that column.
 */
function DialogBody({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="dialog-body"
      className={cn(
        "min-h-0 flex-1 overflow-x-hidden overflow-y-auto overscroll-contain px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)]",
        className
      )}
      {...props}
    />
  )
}

function DialogFooter({
  className,
  showCloseButton = false,
  children,
  ...props
}: React.ComponentProps<"div"> & {
  showCloseButton?: boolean
}) {
  return (
    <div
      data-slot="dialog-footer"
      className={cn(
        "flex shrink-0 flex-col-reverse gap-[var(--nession-shell-space-2)] border-t bg-muted px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-3)] sm:flex-row sm:justify-end",
        className
      )}
      {...props}
    >
      {children}
      {showCloseButton && (
        <DialogPrimitive.Close render={<Button variant="outline" />}>
          Close
        </DialogPrimitive.Close>
      )}
    </div>
  )
}

function DialogTitle({ className, ...props }: DialogPrimitive.Title.Props) {
  return (
    <DialogPrimitive.Title
      data-slot="dialog-title"
      className={cn(overlayTitleClass, className)}
      {...props}
    />
  )
}

function DialogDescription({
  className,
  ...props
}: DialogPrimitive.Description.Props) {
  return (
    <DialogPrimitive.Description
      data-slot="dialog-description"
      className={cn(
        "text-sm text-muted-foreground *:[a]:underline *:[a]:underline-offset-3 *:[a]:hover:text-foreground",
        className
      )}
      {...props}
    />
  )
}

export {
  Dialog,
  DialogBody,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogForm,
  DialogHeader,
  DialogOverlay,
  DialogPortal,
  DialogTitle,
  DialogTrigger,
}
