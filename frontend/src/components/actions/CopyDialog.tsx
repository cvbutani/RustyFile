import type { ActionDialogProps } from '../../lib/fileActions'
import { TransferDialog } from './MoveDialog'

export default function CopyDialog(props: ActionDialogProps) {
  return <TransferDialog mode="copy" {...props} />
}
