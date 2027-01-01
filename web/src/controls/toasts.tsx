import { Toast } from "@base-ui/react/toast";
import { X } from "lucide-react";
import type { ReactNode } from "react";

function Shown({ close }: { close: string }) {
	const { toasts } = Toast.useToastManager();
	return (
		<Toast.Portal>
			<Toast.Viewport className="toasts">
				{toasts.map((toast) => (
					<Toast.Root key={toast.id} toast={toast} className="toast">
						<div>
							<Toast.Title />
							<Toast.Description />
						</div>
						<Toast.Close className="icon-button" aria-label={close}>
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
