import { Text } from "nsh";
import { ComputeToy, useComputeToy } from "./ComputeToy";

export const ComputeToys = () => {
  const toy = useComputeToy(2349);
  return (
    <If when={toy()} else={<Text class="p-4 text-sm text-muted-foreground">Loading compute.toys #2349…</Text>}>
      {(loaded) => <ComputeToy toy={loaded()} />}
    </If>
  );
};
