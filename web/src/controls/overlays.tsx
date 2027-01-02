import { AlertDialog } from "@base-ui/react/alert-dialog";
import { Dialog as BaseDialog } from "@base-ui/react/dialog";
import { Menu as BaseMenu } from "@base-ui/react/menu";
import { Popover as BasePopover } from "@base-ui/react/popover";
import { Fragment, type ReactElement, type ReactNode } from "react";
import { Button, buttonClass } from "./button";
import { cx, surface } from "./classes";

export type MenuItem = {
	label: string;
	act: () => void;
	disabled?: boolean;
	/** More about what it does, in small text under the label. */
	note?: string;
};

const backdrop = cx(
	"fixed inset-0 z-10 bg-overlay motion-safe:transition-opacity motion-safe:duration-200 motion-safe:ease-in-out motion-safe:data-starting-style:opacity-0",
);

/** It fades in from a little smaller, as docs/ui.md has dialogs ("Look and motion"). */
const dialog = cx(
	surface,
	"fixed top-1/2 left-1/2 z-10 max-h-[calc(100dvh-2rem)] w-[min(32rem,100vw-2rem)] -translate-1/2 overflow-auto rounded-2xl p-[1.25rem] motion-safe:transition-[opacity,scale] motion-safe:duration-200 motion-safe:ease-in-out motion-safe:data-starting-style:scale-98 motion-safe:data-starting-style:opacity-0 [&_p]:mt-[0.5rem] [&_p]:text-muted-foreground",
);
const dialogTitle = cx("text-lg leading-normal font-semibold");
const dialogActions = cx("mt-[1.25rem] flex justify-end gap-2");

/**
 * A menu under `trigger`. A line divides its `groups`, and an empty one is left out. `className`
 * only sets how wide it is.
 */
export function Menu({
	trigger,
	disabled,
	groups,
	className,
}: {
	trigger: ReactElement;
	disabled?: boolean;
	groups: MenuItem[][];
	className?: string;
}) {
	return (
		<BaseMenu.Root>
			<BaseMenu.Trigger disabled={disabled} render={trigger} />
			<BaseMenu.Portal>
				<BaseMenu.Positioner
					className="z-10"
					align="start"
					sideOffset={6}
					collisionPadding={8}
				>
					<BaseMenu.Popup
						className={cx(
							surface,
							"max-w-[calc(100vw-1rem)] rounded-lg p-1 outline-none",
							className,
						)}
					>
						{groups
							.filter((group) => group.length)
							.map((group, index) => (
								<Fragment key={group[0].label}>
									{index > 0 && (
										<BaseMenu.Separator className="my-1 h-px bg-border" />
									)}
									{group.map(({ label, act, disabled, note }) => (
										<BaseMenu.Item
											key={label}
											className="min-h-row cursor-pointer content-center rounded-md px-[0.5rem] py-[0.25rem] outline-none data-disabled:cursor-default data-disabled:opacity-50 data-highlighted:bg-accent data-highlighted:text-accent-foreground"
											disabled={disabled}
											onClick={act}
										>
											{label}
											{note && (
												<small className="block text-xs text-muted-foreground">
													{note}
												</small>
											)}
										</BaseMenu.Item>
									))}
								</Fragment>
							))}
					</BaseMenu.Popup>
				</BaseMenu.Positioner>
			</BaseMenu.Portal>
		</BaseMenu.Root>
	);
}

/** Something small that belongs to `trigger` and is no list of actions, which is a [Menu]. */
export function Popover({
	trigger,
	label,
	children,
}: {
	trigger: ReactElement;
	label: string;
	children: ReactNode;
}) {
	return (
		<BasePopover.Root>
			<BasePopover.Trigger render={trigger} />
			<BasePopover.Portal>
				<BasePopover.Positioner
					className="z-10"
					align="start"
					sideOffset={6}
					collisionPadding={8}
				>
					<BasePopover.Popup
						className={cx(
							surface,
							"max-w-[min(24rem,100vw-1rem)] rounded-lg p-[0.75rem]",
						)}
						aria-label={label}
					>
						{children}
					</BasePopover.Popup>
				</BasePopover.Positioner>
			</BasePopover.Portal>
		</BasePopover.Root>
	);
}

/** A short task over the window. Escape and a press beside it close it. */
export function Dialog({
	open,
	close,
	title,
	children,
	actions,
}: {
	open: boolean;
	close: () => void;
	title: string;
	children: ReactNode;
	actions: ReactNode;
}) {
	return (
		<BaseDialog.Root open={open} onOpenChange={(next) => !next && close()}>
			<BaseDialog.Portal>
				<BaseDialog.Backdrop className={backdrop} />
				<BaseDialog.Popup className={dialog}>
					<BaseDialog.Title className={dialogTitle}>{title}</BaseDialog.Title>
					{children}
					<div className={dialogActions}>{actions}</div>
				</BaseDialog.Popup>
			</BaseDialog.Portal>
		</BaseDialog.Root>
	);
}

/** Asks before `act`. Only an answer or Escape closes it. */
export function Confirm({
	open,
	close,
	title,
	body,
	cancel,
	confirm,
	danger = false,
	act,
}: {
	open: boolean;
	close: () => void;
	title: string;
	body: string;
	cancel: string;
	confirm: string;
	/** Whether `act` deletes something. */
	danger?: boolean;
	act: () => void;
}) {
	return (
		<AlertDialog.Root open={open} onOpenChange={(next) => !next && close()}>
			<AlertDialog.Portal>
				<AlertDialog.Backdrop className={backdrop} />
				<AlertDialog.Popup className={dialog}>
					<AlertDialog.Title className={dialogTitle}>{title}</AlertDialog.Title>
					<AlertDialog.Description>{body}</AlertDialog.Description>
					<div className={dialogActions}>
						<AlertDialog.Close className={buttonClass("outline")}>
							{cancel}
						</AlertDialog.Close>
						<Button
							look={danger ? "danger" : "primary"}
							onClick={() => {
								close();
								act();
							}}
						>
							{confirm}
						</Button>
					</div>
				</AlertDialog.Popup>
			</AlertDialog.Portal>
		</AlertDialog.Root>
	);
}
