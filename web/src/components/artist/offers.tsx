// MusicBrainz's aliases for a linked Artist, offered as Variants of its
// name (`GET /api/artists/{id}/variant-offers`, a fresh lookup each time,
// nothing stored). The User ticks the ones they want and adds them with
// `POST /api/artists/{id}/variants`, which keeps every other Variant.
//
// Nothing asks MusicBrainz until the User clicks for it (#1016): opening
// the page shows a button, and the lookup runs once it is clicked, or at
// once when this browser looked in the last few minutes and still has the
// answer.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  CheckboxGroup,
  Code,
  Disclosure,
  Notice,
  Row,
  Skeleton,
  Stack,
  Text,
  toast,
} from "kumimono";
import { Languages } from "lucide-react";
import { useEffect, useState } from "react";

import type { Artist, ArtistVariantOffers, VariantSkipReason } from "@/client";
import {
  addArtistVariantsMutation,
  getArtistQueryKey,
  getArtistVariantOffersOptions,
  getArtistVariantOffersQueryKey,
  meOptions,
} from "@/client/@tanstack/react-query.gen";
import { describeEntry } from "@/components/settings/variant-preferences";
import { ErrorAlert } from "@/components/states";
import { errorCode, errorMessage } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

const skipReasons: Record<VariantSkipReason, string> = {
  original: "is the Original",
  present: "is a Variant already",
};

export function OffersSection({ artist }: { artist: Artist }) {
  const queryClient = useQueryClient();
  const options = getArtistVariantOffersOptions({ path: { id: artist.id } });
  // Which Artist the User asked about: the page can show another Artist
  // without remounting this.
  const [askedFor, setAskedFor] = useState<number>();
  const asked = askedFor === artist.id || queryClient.getQueryData(options.queryKey) !== undefined;
  const offers = useQuery({
    ...options,
    enabled: asked,
    // Each look is a MusicBrainz lookup, at one a second for the whole server.
    staleTime: 5 * 60_000,
    refetchOnWindowFocus: false,
    retry: false,
  });
  return (
    <Card
      icon={Languages}
      title="Variants from MusicBrainz"
      actions={
        asked && (
          <Button
            size="sm"
            icon="retry"
            busy={offers.isFetching}
            onClick={() => void offers.refetch()}
          >
            Look again
          </Button>
        )
      }
    >
      {!asked ? (
        <>
          <Text muted>MusicBrainz may have more names for this Artist, such as its name in another script.</Text>
          <Row>
            <Button icon="search" size="sm" onClick={() => setAskedFor(artist.id)}>
              Check MusicBrainz for Variants
            </Button>
          </Row>
        </>
      ) : offers.isPending ? (
        <>
          <Skeleton width="2/3" />
          <Skeleton width="1/2" />
        </>
      ) : !offers.isError ? (
        <OfferList artist={artist} offers={offers.data} />
      ) : errorCode(offers.error) === "conflict" ? (
        <Notice tone="warning">{errorMessage(offers.error)}</Notice>
      ) : (
        <ErrorAlert title="Couldn't look up MusicBrainz" onRetry={() => void offers.refetch()}>
          {errorMessage(offers.error)}
        </ErrorAlert>
      )}
    </Card>
  );
}

/**
 * What starts ticked: MusicBrainz's main name for a tag the User's display
 * preferences name as it is (not a range), when it replaces nothing. The
 * rest wait for the User.
 */
function startingTicks(offers: ArtistVariantOffers, preferred: string[]): Set<string> {
  return new Set(offers.offers.filter((o) => o.primary && !o.current && preferred.includes(o.tag)).map((o) => o.tag));
}

function OfferList({ artist, offers }: { artist: Artist; offers: ArtistVariantOffers }) {
  const queryClient = useQueryClient();
  const me = useQuery(meOptions());
  const preferred = me.data?.preferences.display_variants ?? [];
  const [ticked, setTicked] = useState(() => startingTicks(offers, preferred));
  const key = JSON.stringify([offers.offers, preferred]);
  // `key` stands for the offers and preferences: a fresh look starts the ticks again.
  useEffect(() => setTicked(startingTicks(offers, preferred)), [key]);
  const add = useMutation({
    ...addArtistVariantsMutation(),
    onSuccess: (data, { body }) => {
      keepAnswer(queryClient, getArtistQueryKey({ path: { id: artist.id } }), data);
      void queryClient.invalidateQueries({ queryKey: getArtistVariantOffersQueryKey({ path: { id: artist.id } }) });
      const n = body.variants.length;
      toast.success(n === 1 ? "1 Variant added" : `${n} Variants added`);
    },
  });
  const chosen = offers.offers.filter((o) => ticked.has(o.tag));

  return (
    <>
      {offers.warnings.map((warning) => (
        <Notice key={warning} tone="warning">
          {warning}
        </Notice>
      ))}
      {offers.offers.length === 0 ? (
        <Text muted>MusicBrainz has no names for this Artist that it doesn't have already.</Text>
      ) : (
        <CheckboxGroup
          label="Offered Variants"
          hint="Tick the names to add as Variants. The Variants the Artist has already stay as they are."
          value={[...ticked]}
          onValueChange={(tags) => setTicked(new Set(tags))}
          options={offers.offers.map((offer) => ({
            value: offer.tag,
            label: (
              <Row gap="title">
                {offer.value}
                {!offer.primary && <Badge>Alternative</Badge>}
              </Row>
            ),
            description: (
              <>
                <Code>{offer.tag}</Code>
                {[describeEntry(offer.tag), offer.current && `Replaces “${offer.current}”`]
                  .filter(Boolean)
                  .map((part) => ` · ${part}`)}
              </>
            ),
          }))}
        />
      )}
      {add.error && <Notice tone="danger">{errorMessage(add.error)}</Notice>}
      {offers.offers.length > 0 && (
        <Row>
          <Button
            icon="add"
            variant="primary"
            size="sm"
            disabled={chosen.length === 0}
            busy={add.isPending}
            onClick={() =>
              add.mutate({
                path: { id: artist.id },
                body: { variants: chosen.map((o) => ({ tag: o.tag, value: o.value })) },
              })
            }
          >
            {chosen.length === 0
              ? "Add Variants"
              : chosen.length === 1
                ? "Add 1 Variant"
                : `Add ${chosen.length} Variants`}
          </Button>
        </Row>
      )}
      {offers.skipped.length > 0 && <Skipped skipped={offers.skipped} />}
    </>
  );
}

function Skipped({ skipped }: { skipped: ArtistVariantOffers["skipped"] }) {
  return (
    <Disclosure
      label={skipped.length === 1 ? "1 name it has already" : `${skipped.length} names it has already`}
    >
      <Stack gap="title">
        {skipped.map((s) => (
          <Text key={`${s.tag} ${s.value}`} size="small" muted>
            <Code>{s.tag}</Code> {s.value} {skipReasons[s.reason]}
          </Text>
        ))}
      </Stack>
    </Disclosure>
  );
}
