import { Loader2 } from "lucide-react"
import { cn } from "cn"

// A small indeterminate spinner for inline/loading states.
function Spinner({ className, ...props }: React.ComponentProps<typeof Loader2>) {
  return <Loader2 className={cn("size-4 animate-spin", className)} {...props} />
}

// A centered spinner + label for panels/pages that are fetching their first data.
function LoadingState({ label = "Loading…", className }: { label?: string; className?: string }) {
  return (
    <div
      className={cn(
        "flex items-center justify-center gap-2 p-6 text-sm text-muted-foreground",
        className,
      )}
    >
      <Spinner />
      <span>{label}</span>
    </div>
  )
}

export { Spinner, LoadingState }
