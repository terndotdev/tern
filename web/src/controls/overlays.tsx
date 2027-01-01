import { AlertDialog } from "@base-ui/react/alert-dialog";
import { Dialog as BaseDialog } from "@base-ui/react/dialog";
import { Menu as BaseMenu } from "@base-ui/react/menu";
import { Popover as BasePopover } from "@base-ui/react/popover";
import { Fragment, type ReactElement, type ReactNode } from "react";
import { Button, buttonClass } from "./button";

export type MenuItem = {
	label: string;
	act: () => void;
	disabled?: boolean;
	/** More about what it does, in small text under the label. */
	note?: string;
};

/** A menu under `trigger`. A line divides its `groups`, and an empty one is left out. */
export function Menu({
	trigger,
	disabled,
	groups,
	className = "",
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
					className="positioner"
					align="start"
					sideOffset={6}
					collisionPadding={8}
				>
					<BaseMenu.Popup className={`menu ${className}`}>
						{groups
							.filter((group) => group.length)
							.map((group, index) => (
								<Fragment key={group[0].label}>
									{index > 0 && <BaseMenu.Separator className="menu-rule" />}
									{group.map(({ label, act, disabled, note }) => (
										<BaseMenu.Item
											key={label}
											className="menu-item"
											disabled={disabled}
											onClick={act}
										>
											{label}
											{note && <small>{note}</small>}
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
					className="positioner"
					align="start"
					sideOffset={6}
					collisionPadding={8}
				>
					<BasePopover.Popup className="popover" aria-label={label}>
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
				<BaseDialog.Backdrop className="backdrop" />
				<BaseDialog.Popup className="dialog">
					<BaseDialog.Title>{title}</BaseDialog.Title>
					{children}
					<div className="dialog-actions">{actions}</div>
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
				<AlertDialog.Backdrop className="backdrop" />
				<AlertDialog.Popup className="dialog">
					<AlertDialog.Title>{title}</AlertDialog.Title>
					<AlertDialog.Description>{body}</AlertDialog.Description>
					<div className="dialog-actions">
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
