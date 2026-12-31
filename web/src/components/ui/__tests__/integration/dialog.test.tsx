import { describe, expect, it } from 'vitest';
import { render, screen } from '@testing-library/react';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogForm,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog';
import {
  overlaySizeClass,
  overlayViewportHeightClass,
  overlayViewportWidthClass,
} from '@/components/ui/overlayStyles';

describe('Dialog three-zone anatomy', () => {
  it('renders the header, body and footer as one ordered surface', () => {
    render(
      <Dialog open>
        <DialogContent data-testid="anatomy-dialog">
          <DialogHeader>
            <DialogTitle>Anatomy</DialogTitle>
          </DialogHeader>
          <DialogBody data-testid="anatomy-body">Fields</DialogBody>
          <DialogFooter>
            <button type="button">Save</button>
          </DialogFooter>
        </DialogContent>
      </Dialog>,
    );

    const dialog = screen.getByTestId('anatomy-dialog');
    const header = dialog.querySelector('[data-slot="dialog-header"]');
    const body = screen.getByTestId('anatomy-body');
    const footer = dialog.querySelector('[data-slot="dialog-footer"]');

    expect(header).not.toBeNull();
    expect(body).toHaveAttribute('data-slot', 'dialog-body');
    expect(footer).not.toBeNull();
    // One ordered shell: Header → Body → Footer. The footer is not a second
    // floating layer and no consumer owns a second scroll body.
    expect(header!.nextElementSibling).toBe(body);
    expect(body.nextElementSibling).toBe(footer);
    expect(body).toHaveTextContent('Fields');
    expect(footer).toContainElement(screen.getByRole('button', { name: 'Save' }));
  });

  it('maps every semantic size role to a single min() viewport clamp (#5831)', () => {
    for (const role of ['compact', 'standard', 'wide', 'xl'] as const) {
      expect(overlaySizeClass(role)).toBe(
        `w-[min(var(--nession-overlay-viewport-max-width),var(--nession-overlay-${role}-max-width))]`,
      );
    }
  });

  it('keeps trailing viewport width and height clamps after consumer overrides (#5831)', () => {
    render(
      <Dialog open>
        <DialogContent
          size="xl"
          className="max-w-3xl max-h-full"
          data-testid="clamped-dialog"
        >
          <DialogHeader>
            <DialogTitle>Clamped</DialogTitle>
          </DialogHeader>
          <DialogBody>Content</DialogBody>
        </DialogContent>
      </Dialog>,
    );

    const dialog = screen.getByTestId('clamped-dialog');
    expect(dialog).toHaveAttribute('data-size', 'xl');
    expect(dialog.className).toContain(overlaySizeClass('xl'));
    expect(dialog.className).toContain(overlayViewportWidthClass);
    expect(dialog.className).toContain(overlayViewportHeightClass);
    expect(dialog.className).not.toContain('max-w-3xl');
    expect(dialog.className).not.toContain('max-h-full');
  });

  it('renders DialogForm as a bounded flex column for DialogBody + DialogFooter (#5831)', () => {
    render(
      <Dialog open>
        <DialogContent size="standard">
          <DialogHeader>
            <DialogTitle>Form</DialogTitle>
          </DialogHeader>
          <DialogForm data-testid="bounded-form">
            <DialogBody>Fields</DialogBody>
            <DialogFooter>
              <button type="submit">Save</button>
            </DialogFooter>
          </DialogForm>
        </DialogContent>
      </Dialog>,
    );

    const form = screen.getByTestId('bounded-form');
    expect(form).toHaveAttribute('data-slot', 'dialog-form');
    expect(form).toHaveClass('flex', 'min-h-0', 'flex-1', 'flex-col', 'overflow-hidden');
  });
});

describe('AlertDialog scrollability and viewport clamps (#5831)', () => {
  it('stays vertically scrollable with trailing viewport clamps despite overrides', () => {
    render(
      <AlertDialog open>
        <AlertDialogContent
          data-testid="clamped-alert"
          className="max-w-3xl max-h-full"
        >
          <AlertDialogHeader>
            <AlertDialogTitle>Confirm</AlertDialogTitle>
            <AlertDialogDescription>Action description.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction>OK</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>,
    );

    const alert = screen.getByTestId('clamped-alert');
    expect(alert).toHaveClass('flex', 'flex-col', 'overflow-x-hidden', 'overflow-y-auto', 'overscroll-contain');
    expect(alert.className).toContain(overlaySizeClass('compact'));
    expect(alert.className).toContain(overlayViewportWidthClass);
    expect(alert.className).toContain(overlayViewportHeightClass);
    expect(alert.className).not.toContain('max-w-3xl');
    expect(alert.className).not.toContain('max-h-full');
  });
});
