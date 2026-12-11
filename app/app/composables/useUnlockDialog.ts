/** Whether the file vault's unlock dialog is open; one dialog for the app. */
export function useUnlockDialog() {
  const open = useState('unlock-dialog-open', () => false)
  return {
    open,
    show: () => { open.value = true },
  }
}
