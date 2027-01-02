import { Toast } from "@base-ui/react/toast";
import { X } from "lucide-react";
import type { ReactNode } from "react";
import { iconButtonClass } from "./button";
import { cx, surface } from "./classes";

function Shown({ close }: { close: string }) {
	const { toasts } = Toast.useToastManager();
	return (
		<Toast.Portal>
			<Toast.Viewport className="fixed top-[calc(12px+var(--spacing-safe-top))] right-3 z-10 grid w-[min(22rem,100vw-24px)] gap-2">
				{toasts.map((toast) => (
					<Toast.Root
						key={toast.id}
						toast={toast}
						className={cx(
							surface,
							"flex items-start gap-2 rounded-xl p-[0.75rem]",
						)}
					>
						<div className="flex-1">
							<Toast.Title className="font-semibold" />
							<Toast.Description className="text-muted-foreground" />
						</div>
						<Toast.Close
							className={iconButtonClass("plain")}
							aria-label={close}
						>
							<X size={14} />
						</Toast.Close>
					</Toast.Root>
				))}
			</Toast.Viewport>
		</Toast.Portal>
	);
}

/** Shows the toasts of everything under it at the top right. `close` names their × button. */
export function Toasts({
	close,
	children,
}: {
	close: string;
	children: ReactNode;
}) {
	return (
		<Toast.Provider>
			{children}
			<Shown close={close} />
		</Toast.Provider>
	);
}

/** Gives a function that shows a toast. It takes the keyboard focus from nothing. */
export function useToast() {
	const { add } = Toast.useToastManager();
	return (title: string, description?: string) => {
		add({ title, description });
	};
}
