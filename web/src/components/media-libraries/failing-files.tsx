// The files of a Mirror that keep failing (#1201, #1172), each with why, on
// its own tab. The server tries them by itself, less and less often; Retry
// has it try them now, such as after making room on a full disk.

import { useMutation } from "@tanstack/react-query";
import { Button, Card, ItemRow, ItemRows, Row, ShowAllButton, Text, toast } from "kumimono";
import { FileWarning } from "lucide-react";
import { useState } from "react";

import { tryMediaLibraryAgainMutation } from "@/client/@tanstack/react-query.gen";
import { type Mirror, problemOf } from "@/components/media-libraries/mirrors";
import { useIsAdmin } from "@/lib/admin";
import { bytes, errorMessage, formatNumber } from "@/lib/format";

const SHOWN = 5;

export function FailingFiles({ mirror }: { mirror: Mirror }) {
  const admin = useIsAdmin();
  const [all, setAll] = useState(false);
  const retry = useMutation({
    ...tryMediaLibraryAgainMutation(),
    onSuccess: () =>
      toast.success(`Trying ${files === 1 ? "it" : "them"} again`, { description: "What still fails stays in the list." }),
    onError: (error) => toast.danger("Couldn't try again", { description: errorMessage(error) }),
  });
  const problem = problemOf(mirror.follows, "failing_files");
  if (!problem) return null;
  const { failing, files } = problem;
  const paused = mirror.follows.state === "paused";
  return (
    <Card
      icon={FileWarning}
      title="Files that keep failing"
      description={`${files === 1 ? "It has" : "Each has"} failed 3 times or more. ${
        paused
          ? "Nothing is tried while the Mirror is paused"
          : `${files === 1 ? "It's" : "They're"} tried again when something changes, and now and then${admin ? ", or when you ask for it" : ""}`
      }`}
      actions={
        admin && (
          <Button
            icon="retry"
            busy={retry.isPending}
            disabledReason={paused ? "It's paused: say first whether to keep its Holdings" : undefined}
            onClick={() => retry.mutate({ path: { id: mirror.id } })}
          >
            Retry
          </Button>
        )
      }
      flush
      footer={
        failing.length > SHOWN || files > failing.length ? (
          <Row>
            <ShowAllButton total={failing.length} limit={SHOWN} open={all} onOpenChange={setAll} />
            {files > failing.length && (
              <Text size="small" muted>{`The first ${formatNumber(failing.length)} of ${formatNumber(files)}, by folder`}</Text>
            )}
          </Row>
        ) : undefined
      }
    >
      <ItemRows label="Files that keep failing">
        {(all ? failing : failing.slice(0, SHOWN)).map((file) => (
          <ItemRow
            key={file.path}
            title={file.path}
            mono
            description={file.message}
            detail={file.size == null ? undefined : bytes(file.size)}
          />
        ))}
      </ItemRows>
    </Card>
  );
}
