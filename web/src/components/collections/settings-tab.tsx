// A Collection's Settings tab: its name, default Media library and owner,
// and who it's shared with (the last two for its owner and Administrators to
// change). One the User may only view shows its settings as facts (#83).

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Card, DetailColumns, Fact, Facts, Form, FormFooter, Notice, toast, UserName } from "kumimono";
import { Layers } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import type { Collection } from "@/client";
import { getCollectionOptions, replaceCollectionMutation } from "@/client/@tanstack/react-query.gen";
import { LeaveGuard } from "@/components/leave-guard";
import { StaleNotice } from "@/components/stale-notice";
import { canEdit } from "@/lib/catalogue";
import { errorCode, errorMessage, serverMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";
import { useUserNames } from "@/lib/user-names";

import { type CollectionDraft, CollectionFields, useLibraryName } from "./collection-form";
import { GiveConfirm, OwnerField, saveKey } from "./owner";
import { accessLabel, SharingCard } from "./sharing";

export function SettingsTab({ collection }: { collection: Collection }) {
  if (!canEdit(collection)) return <ReadOnlySettings collection={collection} />;
  return (
    <DetailColumns
      start={<SettingsForm collection={collection} />}
      end={collection.may_share && <SharingCard collection={collection} />}
    />
  );
}

/** What a User who may only view the Collection sees of its settings. */
function ReadOnlySettings({ collection }: { collection: Collection }) {
  const library = useLibraryName(collection.default_media_library_id);
  return (
    <DetailColumns
      start={
        <Card icon={Layers} title="Collection">
          <Facts>
            <Fact label="Name">{collection.name}</Fact>
            <Fact label="Default Media library">{library}</Fact>
            <Fact label="Owner">
              <UserName {...collection.owner} />
            </Fact>
            <Fact label="You">{accessLabel[collection.access]}</Fact>
          </Facts>
        </Card>
      }
      end={null}
    />
  );
}

function SettingsForm({ collection }: { collection: Collection }) {
  const saved: CollectionDraft = {
    name: collection.name,
    default_media_library_id: collection.default_media_library_id ?? null,
  };
  const [draft, setDraft] = useState(saved);
  const [owner, setOwner] = useState(collection.owner);
  const [giving, setGiving] = useState(false);
  const { nameOf } = useUserNames();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  // A save elsewhere (or this one) moves the form on, and the save then
  // starts from that revision: one refused as out of date (the live
  // updates were down, say) offers Reload, which keeps the draft.
  const [base, setBase] = useState(collection.revision);
  const keepDraft = useRef(false);
  useEffect(() => {
    if (!keepDraft.current) {
      setDraft({ name: collection.name, default_media_library_id: collection.default_media_library_id ?? null });
      setOwner({
        id: collection.owner.id,
        name: collection.owner.name,
        username: collection.owner.username,
      });
    }
    keepDraft.current = false;
    setBase(collection.revision);
  }, [
    collection.name,
    collection.default_media_library_id,
    collection.owner.id,
    collection.owner.name,
    collection.owner.username,
    collection.revision,
  ]);
  const given = collection.may_share && owner.id !== collection.owner.id;
  const save = useMutation({
    ...replaceCollectionMutation(),
    mutationKey: saveKey(collection.id),
    onSuccess: async (now) => {
      toast.success(
        now.owner.id === collection.owner.id
          ? "Saved"
          : `The owner of the Collection ${now.name} has been changed to ${nameOf(now.owner)}`,
      );
      // Theirs no longer, and not shared with them: this page would only say
      // that there is no such Collection.
      if (now.access === "hidden") await navigate({ to: "/collections", ignoreBlocker: true });
      void queryClient.invalidateQueries();
    },
    onSettled: () => setGiving(false),
  });
  const reload = async () => {
    keepDraft.current = true;
    const fresh = await queryClient.fetchQuery({ ...getCollectionOptions({ path: { id: collection.id } }), staleTime: 0 });
    setBase(fresh.revision);
    save.reset();
  };
  const changed =
    given || draft.name.trim() !== saved.name || draft.default_media_library_id !== saved.default_media_library_id;
  const stale = isStale(save.error);
  // The server's 409 for a name says only "the owner", who isn't the one the page shows.
  const taken = given && errorCode(save.error) === "conflict" && !!serverMessage(save.error)?.includes("already has a");
  const refusal = taken
    ? `${nameOf(owner)} already has a Collection called ${save.variables?.body.name}. Give this one another name first.`
    : errorMessage(save.error);
  const send = () =>
    save.mutate({
      path: { id: collection.id },
      headers: ifMatch(base),
      body: {
        name: draft.name.trim(),
        default_media_library_id: draft.default_media_library_id,
        // Left out, it stays whoever's it is.
        owner_id: given ? owner.id : undefined,
      },
    });

  return (
    <Form
      label="Collection"
      dirty={changed}
      onSubmit={() => {
        if (!changed || stale || save.isPending) return;
        if (given) setGiving(true);
        else send();
      }}
    >
      <LeaveGuard dirty={changed} name={collection.name} />
      <Card
        icon={Layers}
        title="Collection"
        footer={
          <FormFooter
            busy={save.isPending}
            onCancel={() => {
              setDraft(saved);
              setOwner(collection.owner);
              save.reset();
            }}
            notice={save.error && !stale ? <Notice tone="danger">{refusal}</Notice> : undefined}
          />
        }
      >
        {stale && <StaleNotice what="Collection" onReload={reload} />}
        <CollectionFields draft={draft} onChange={setDraft} />
        {collection.may_share ? (
          <OwnerField collection={collection} value={owner} onChange={setOwner} />
        ) : (
          <Facts>
            <Fact label="Owner">
              <UserName {...collection.owner} />
            </Fact>
          </Facts>
        )}
      </Card>
      <GiveConfirm
        collection={collection}
        to={owner}
        open={giving}
        busy={save.isPending}
        onCancel={() => setGiving(false)}
        onConfirm={send}
      />
    </Form>
  );
}
