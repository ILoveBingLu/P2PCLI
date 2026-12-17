// P2PCLI 的界面组件：软件本身和插件共用这一份，插件里用它就和软件长得一样
export {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "./alert-dialog";
export { Alert, AlertDescription, AlertTitle } from "./alert";
export { Badge } from "./badge";
export { Button } from "./button";
export { Card, CardContent, CardFooter, CardHeader, CardTitle } from "./card";
export {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "./dialog";
export {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "./empty";
export { Field, FieldDescription, FieldGroup, FieldLabel } from "./field";
export { Input } from "./input";
export { Separator } from "./separator";
export { toast, Toaster } from "./toast";
export { Tooltip, TooltipTrigger } from "./tooltip";
export { cn } from "./utils";
export {
  enUiLabels,
  setUiLabels,
  UiLabelsProvider,
  useUiLabels,
  zhUiLabels,
  type UiLabels,
} from "./labels";
