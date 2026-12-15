export const MODAL_STATE = "jt-modal-state";

/** Whether any modal is open, and the modal whose change decided it. */
export type ModalState = { open: boolean; modal: HTMLElement };

const modalLayers = new Set<HTMLElement>();

export function setModalLayer(modal: HTMLElement, open: boolean): void {
  const wasOpen = modalLayers.size > 0;
  modalLayers.delete(modal);
  if (open) {
    modalLayers.add(modal);
  }
  const isOpen = modalLayers.size > 0;
  if (wasOpen !== isOpen) {
    window.dispatchEvent(new CustomEvent<ModalState>(MODAL_STATE, { detail: { open: isOpen, modal } }));
  }
}

export function activeModalLayer(): HTMLElement | undefined {
  return [...modalLayers].findLast((modal) => modal.isConnected);
}
